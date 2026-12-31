"""Private Windows Job ownership. Native calls occur only in explicitly run hosted stages.

Mechanism tests replace the API boundary; importing this file does not touch Win32.
"""
from __future__ import annotations
import ctypes as C
from ctypes import wintypes as W
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import threading
import time
from cua_wrapper_perf_common import (Invalid,LIMITS,MIB,compact,digest,file_hash,require)

# Benchmark workers own explicit pipes. CREATE_NO_WINDOW can still start a
# console host, an unbound descendant which the debug gate must reject.
DETACHED_PROCESS=0x8  # Not CREATE_BREAKAWAY_FROM_JOB.
H=C.c_void_p; SZ=C.c_size_t; U64=C.c_uint64; DWORD=C.c_uint32
class SA(C.Structure):
    _fields_=[("nLength",DWORD),("lpSecurityDescriptor",H),("bInheritHandle",W.BOOL)]
class IO(C.Structure):
    _fields_=[(n,U64) for n in ("ReadOperationCount","WriteOperationCount","OtherOperationCount",
        "ReadTransferCount","WriteTransferCount","OtherTransferCount")]
class BASIC(C.Structure):
    _fields_=[("PerProcessUserTimeLimit",C.c_int64),("PerJobUserTimeLimit",C.c_int64),
        ("LimitFlags",DWORD),("MinimumWorkingSetSize",SZ),("MaximumWorkingSetSize",SZ),
        ("ActiveProcessLimit",DWORD),("Affinity",SZ),("PriorityClass",DWORD),("SchedulingClass",DWORD)]
class EXTENDED(C.Structure):
    _fields_=[("BasicLimitInformation",BASIC),("IoInfo",IO),("ProcessMemoryLimit",SZ),
        ("JobMemoryLimit",SZ),("PeakProcessMemoryUsed",SZ),("PeakJobMemoryUsed",SZ)]
class MEMORY(C.Structure):
    _fields_=[("cb",DWORD),("PageFaultCount",DWORD)]+[(n,SZ) for n in
        ("PeakWorkingSetSize","WorkingSetSize","QuotaPeakPagedPoolUsage","QuotaPagedPoolUsage",
         "QuotaPeakNonPagedPoolUsage","QuotaNonPagedPoolUsage","PagefileUsage","PeakPagefileUsage","PrivateUsage")]
class STARTUP(C.Structure):
    _fields_=[("cb",DWORD),("lpReserved",W.LPWSTR),("lpDesktop",W.LPWSTR),("lpTitle",W.LPWSTR),
        ("dwX",DWORD),("dwY",DWORD),("dwXSize",DWORD),("dwYSize",DWORD),
        ("dwXCountChars",DWORD),("dwYCountChars",DWORD),("dwFillAttribute",DWORD),
        ("dwFlags",DWORD),("wShowWindow",W.WORD),("cbReserved2",W.WORD),
        ("lpReserved2",H),("hStdInput",H),("hStdOutput",H),("hStdError",H)]
class STARTUPEX(C.Structure):
    _fields_=[("StartupInfo",STARTUP),("lpAttributeList",H)]
class PI(C.Structure):
    _fields_=[("hProcess",H),("hThread",H),("dwProcessId",DWORD),("dwThreadId",DWORD)]
class PBI(C.Structure):
    _fields_=[("ExitStatus",C.c_int32),("PebBaseAddress",H),("AffinityMask",SZ),
        ("BasePriority",C.c_int32),("UniqueProcessId",SZ),("InheritedFromUniqueProcessId",SZ)]
class TOKEN_USER(C.Structure):
    _fields_=[("Sid",H),("Attributes",DWORD)]


class EXCEPTION_RECORD(C.Structure):
    _fields_=[("ExceptionCode",DWORD),("ExceptionFlags",DWORD),("ExceptionRecord",H),
        ("ExceptionAddress",H),("NumberParameters",DWORD),("ExceptionInformation",SZ*15)]
class EXCEPTION_INFO(C.Structure):
    _fields_=[("ExceptionRecord",EXCEPTION_RECORD),("dwFirstChance",DWORD)]
class CREATE_PROCESS_INFO(C.Structure):
    _fields_=[("hFile",H),("hProcess",H),("hThread",H),("lpBaseOfImage",H),
        ("dwDebugInfoFileOffset",DWORD),("nDebugInfoSize",DWORD),("lpThreadLocalBase",H),
        ("lpStartAddress",H),("lpImageName",H),("fUnicode",W.WORD)]
class DEBUG_UNION(C.Union):
    _fields_=[("Exception",EXCEPTION_INFO),("CreateProcessInfo",CREATE_PROCESS_INFO),
        ("LoadDllFile",H),("ExitCode",DWORD)]
class DEBUG_EVENT(C.Structure):
    _fields_=[("dwDebugEventCode",DWORD),("dwProcessId",DWORD),("dwThreadId",DWORD),("u",DEBUG_UNION)]


class WinAPI:
    debug_tree=True
    def __init__(self):
        require(os.name=="nt","Windows supervisor unavailable on this host")
        self.k=C.WinDLL("kernel32",use_last_error=True)
        self.a=C.WinDLL("advapi32",use_last_error=True)
        self.p=C.WinDLL("psapi",use_last_error=True)
        self.nt=C.WinDLL("ntdll")
        self._bind(self.nt,"NtQueryInformationProcess",
                   [H,C.c_int,C.POINTER(PBI),DWORD,C.POINTER(DWORD)],C.c_int32)
        self._bind(self.k,"CreateJobObjectW",[C.POINTER(SA),W.LPCWSTR],H)
        self._bind(self.k,"SetInformationJobObject",[H,C.c_int,H,DWORD],W.BOOL)
        self._bind(self.k,"QueryInformationJobObject",[H,C.c_int,H,DWORD,C.POINTER(DWORD)],W.BOOL)
        self._bind(self.k,"AssignProcessToJobObject",[H,H],W.BOOL)
        self._bind(self.k,"IsProcessInJob",[H,H,C.POINTER(W.BOOL)],W.BOOL)
        self._bind(self.k,"TerminateJobObject",[H,W.UINT],W.BOOL)
        self._bind(self.k,"GetCurrentProcess",[],H)
        self._bind(self.k,"GetProcessAffinityMask",[H,C.POINTER(SZ),C.POINTER(SZ)],W.BOOL)
        self._bind(self.k,"SetProcessAffinityMask",[H,SZ],W.BOOL)
        self._bind(self.k,"SetHandleInformation",[H,DWORD,DWORD],W.BOOL)
        self._bind(self.k,"GetHandleInformation",[H,C.POINTER(DWORD)],W.BOOL)
        self._bind(self.k,"CloseHandle",[H],W.BOOL)
        self._bind(self.k,"DuplicateHandle",[H,H,H,C.POINTER(H),DWORD,W.BOOL,DWORD],W.BOOL)
        self._bind(self.k,"OpenProcess",[DWORD,W.BOOL,DWORD],H)
        self._bind(self.k,"QueryFullProcessImageNameW",[H,DWORD,W.LPWSTR,C.POINTER(DWORD)],W.BOOL)
        self._bind(self.k,"GetProcessTimes",[H,H,H,H,H],W.BOOL)
        self._bind(self.k,"QueryProcessCycleTime",[H,C.POINTER(U64)],W.BOOL)
        self._bind(self.k,"GetExitCodeProcess",[H,C.POINTER(DWORD)],W.BOOL)
        self._bind(self.k,"WaitForSingleObject",[H,DWORD],DWORD)
        self._bind(self.k,"CreatePipe",[C.POINTER(H),C.POINTER(H),C.POINTER(SA),DWORD],W.BOOL)
        self._bind(self.k,"InitializeProcThreadAttributeList",[H,DWORD,DWORD,C.POINTER(SZ)],W.BOOL)
        self._bind(self.k,"UpdateProcThreadAttribute",[H,DWORD,SZ,H,SZ,H,H],W.BOOL)
        self._bind(self.k,"DeleteProcThreadAttributeList",[H],None)
        self._bind(self.k,"CreateProcessW",[W.LPCWSTR,W.LPWSTR,C.POINTER(SA),C.POINTER(SA),
            W.BOOL,DWORD,H,W.LPCWSTR,H,C.POINTER(PI)],W.BOOL)
        self._bind(self.k,"ResumeThread",[H],DWORD)
        self._bind(self.k,"WaitForDebugEvent",[C.POINTER(DEBUG_EVENT),DWORD],W.BOOL)
        self._bind(self.k,"ContinueDebugEvent",[DWORD,DWORD,DWORD],W.BOOL)
        self._bind(self.k,"DebugSetProcessKillOnExit",[W.BOOL],W.BOOL)
        self._bind(self.k,"LocalFree",[H],H)
        self._bind(self.k,"CreateDirectoryW",[W.LPCWSTR,C.POINTER(SA)],W.BOOL)
        self._bind(self.a,"OpenProcessToken",[H,DWORD,C.POINTER(H)],W.BOOL)
        self._bind(self.a,"GetTokenInformation",[H,C.c_int,H,DWORD,C.POINTER(DWORD)],W.BOOL)
        self._bind(self.a,"ConvertSidToStringSidW",[H,C.POINTER(W.LPWSTR)],W.BOOL)
        self._bind(self.a,"ConvertStringSecurityDescriptorToSecurityDescriptorW",
            [W.LPCWSTR,DWORD,C.POINTER(H),C.POINTER(DWORD)],W.BOOL)
        self._bind(self.p,"GetProcessMemoryInfo",[H,C.POINTER(MEMORY),DWORD],W.BOOL)
    @staticmethod
    def _bind(dll,name,args,result):
        f=getattr(dll,name);f.argtypes=args;f.restype=result
    @staticmethod
    def check(ok,operation):
        if not ok:
            code=C.get_last_error()
            error=Invalid(operation+" Win32="+str(code))
            error.winerror=code
            raise error
    def close(self,handle):
        if handle:self.check(self.k.CloseHandle(handle),"CloseHandle")
    def duplicate(self,h):
        out=H();current=self.k.GetCurrentProcess()
        self.check(self.k.DuplicateHandle(current,h,current,C.byref(out),0,False,2),"duplicate private Job")
        return out.value
    def affinity(self):
        available=SZ();system=SZ()
        self.check(self.k.GetProcessAffinityMask(self.k.GetCurrentProcess(),C.byref(available),
            C.byref(system)),"GetProcessAffinityMask")
        require(available.value!=0,"empty available affinity")
        return available.value
    def job(self,affinity,process_bytes,job_bytes):
        h=self.k.CreateJobObjectW(None,None);self.check(h,"CreateJobObject")
        try:
            self.check(self.k.SetHandleInformation(h,1,0),"non-inheritable Job")
            flags=DWORD();self.check(self.k.GetHandleInformation(h,C.byref(flags)),"Job handle flags")
            require(flags.value&1==0,"inheritable Job handle")
            limits=EXTENDED();limits.BasicLimitInformation.LimitFlags=0x2000|0x400|0x100|0x200|0x10
            limits.BasicLimitInformation.Affinity=affinity
            limits.ProcessMemoryLimit=process_bytes;limits.JobMemoryLimit=job_bytes
            self.check(self.k.SetInformationJobObject(h,9,C.byref(limits),C.sizeof(limits)),"Job limits")
            actual=EXTENDED()
            self.check(self.k.QueryInformationJobObject(h,9,C.byref(actual),C.sizeof(actual),None),"Job limits readback")
            require(actual.ProcessMemoryLimit==process_bytes and actual.JobMemoryLimit==job_bytes and
                actual.BasicLimitInformation.Affinity==affinity and
                actual.BasicLimitInformation.LimitFlags & limits.BasicLimitInformation.LimitFlags ==
                    limits.BasicLimitInformation.LimitFlags,"Job limit readback mismatch")
            return h
        except BaseException:self.close(h);raise
    def members(self,job):
        # Enabled only for authored preflight Jobs, never measured workers.
        samples=[] if getattr(self,"member_diagnostics",False) is True else None
        count=64
        try:
            while count<=4096:
                size=8+C.sizeof(SZ)*count;buf=C.create_string_buffer(size)
                returned=DWORD() if samples is not None else None
                ok=bool(self.k.QueryInformationJobObject(job,3,buf,size,
                    C.byref(returned) if returned is not None else None))
                error=None if ok else C.get_last_error()
                assigned=DWORD.from_buffer(buf,0).value if ok else None
                listed=DWORD.from_buffer(buf,4).value if ok else None
                if samples is not None:
                    samples.append((count,ok,error,assigned,listed,returned.value))
                if ok:
                    require(listed<=count and listed<=assigned<=4096,"invalid Job membership counts")
                    # Never credit a partial or merged list, even on success.
                    if listed==assigned:
                        return [SZ.from_buffer(buf,8+i*C.sizeof(SZ)).value for i in range(listed)]
                else:
                    require(error==234,"Job membership query failed")
                count*=2
            raise Invalid("Job member inventory cap")
        except Invalid as exc:
            if samples is not None:exc.job_query=tuple(samples)
            raise
    def owned(self,job,pid):
        h=self.k.OpenProcess(0x1000|0x400|0x10|0x100|1|0x100000,False,pid)
        self.check(h,"Open exact Job member")
        try:
            belongs=W.BOOL();self.check(self.k.IsProcessInJob(h,job,C.byref(belongs)),"IsProcessInJob")
            require(belongs.value,"PID no longer belongs to exact Job")
            return h
        except BaseException:self.close(h);raise
    def identity(self,h):
        image=C.create_unicode_buffer(32768);length=DWORD(len(image))
        self.check(self.k.QueryFullProcessImageNameW(h,0,image,C.byref(length)),"process image")
        created=U64();exited=U64();kernel=U64();user=U64()
        self.check(self.k.GetProcessTimes(h,C.byref(created),C.byref(exited),C.byref(kernel),
            C.byref(user)),"process creation identity")
        return dict(image=str(Path(image.value).resolve()),created=created.value)
    def parent_pid(self,h,pid):
        # ProcessBasicInformation on the retained peer, never a PID lookup of its parent.
        info=PBI();used=DWORD();size=C.sizeof(info)
        status=self.nt.NtQueryInformationProcess(h,0,C.byref(info),size,C.byref(used))
        parent=info.InheritedFromUniqueProcessId
        require(status==0 and used.value==size and info.UniqueProcessId==pid and
                0<parent<=0xffffffff and parent!=pid,"invalid native peer parent query")
        return parent
    def snapshot(self,h):
        # A positive signal is stable. Never cache counters/status from before
        # that signal as final, or turn WAIT_FAILED into a live observation.
        status=self.k.WaitForSingleObject(h,0)
        require(status in (0,258),"process wait failed")
        exited=status==0
        cycles=U64();self.check(self.k.QueryProcessCycleTime(h,C.byref(cycles)),"process cycles")
        mem=MEMORY();mem.cb=C.sizeof(mem)
        self.check(self.p.GetProcessMemoryInfo(h,C.byref(mem),mem.cb),"process memory")
        exit_code=DWORD(259)
        if exited:
            self.check(self.k.GetExitCodeProcess(h,C.byref(exit_code)),"exit code")
            require(exit_code.value!=259,"signalled process still active")
        return dict(cycles=cycles.value,rss=mem.WorkingSetSize,peak_rss=mem.PeakWorkingSetSize,
            commit=mem.PrivateUsage,peak_commit=mem.PeakPagefileUsage,
            exited=exited,exit_code=exit_code.value)
    def job_peak(self,job):
        info=EXTENDED();self.check(self.k.QueryInformationJobObject(job,9,C.byref(info),
            C.sizeof(info),None),"Job peak accounting")
        return info.PeakJobMemoryUsed
    def assign(self,job,h):
        self.check(self.k.AssignProcessToJobObject(job,h),"AssignProcessToJobObject")
    def terminate(self,job):self.check(self.k.TerminateJobObject(job,124),"TerminateJobObject")
    def debug_event(self,timeout_ms=5):
        event=DEBUG_EVENT()
        if self.k.WaitForDebugEvent(C.byref(event),timeout_ms):return event
        require(C.get_last_error()==121,"WaitForDebugEvent failed")
        return None
    def debug_continue(self,event,status):
        self.check(self.k.ContinueDebugEvent(event.dwProcessId,event.dwThreadId,status),"ContinueDebugEvent")
    def debug_kill_on_exit(self):
        self.check(self.k.DebugSetProcessKillOnExit(True),"private debugger kill-on-exit")
    def spawn_suspended(self,argv,env,cwd,job,*,debug,check,prepare):
        """Check cancellation across every transfer. Only stdio is inherited."""
        from contextlib import ExitStack
        import msvcrt
        inherit=SA(C.sizeof(SA),None,True)
        child=[];parent=[];streams=[];pi=PI();assigned=False

        def rollback():
            if assigned:
                self.terminate(job)
            else:
                # A one-shot Job termination cannot reach this suspended child.
                self._bind(self.k,"TerminateProcess",[H,W.UINT],W.BOOL)
                self.check(self.k.TerminateProcess(pi.hProcess,125),"terminate unassigned suspended child")

        # A failed close must neither skip other resources nor cause a second
        # close of a possibly recycled value. Move each pipe HANDLE -> fd -> file.
        with ExitStack() as transfer:
            with ExitStack() as temporary:
                for index in range(3):
                    read=H();write=H()
                    self.check(self.k.CreatePipe(C.byref(read),C.byref(write),
                        C.byref(inherit),65536),"CreatePipe")
                    ch,pa=(read.value,write.value) if index==0 else (write.value,read.value)
                    temporary.callback(self.close,ch)
                    raw=temporary.enter_context(ExitStack())
                    raw.callback(self.close,pa)
                    self.check(self.k.SetHandleInformation(pa,1,0),"private parent pipe")
                    child.append(ch);parent.append((pa,raw))
                length=SZ();self.k.InitializeProcThreadAttributeList(None,1,0,C.byref(length))
                attrs=C.create_string_buffer(length.value)
                self.check(self.k.InitializeProcThreadAttributeList(attrs,1,0,C.byref(length)),"attribute list")
                temporary.callback(self.k.DeleteProcThreadAttributeList,attrs)
                inherited=(H*3)(*child)
                self.check(self.k.UpdateProcThreadAttribute(attrs,0,0x20002,inherited,C.sizeof(inherited),None,None),
                           "stdio handle whitelist")
                si=STARTUPEX();si.StartupInfo.cb=C.sizeof(si);si.StartupInfo.dwFlags=0x100
                si.StartupInfo.hStdInput,si.StartupInfo.hStdOutput,si.StartupInfo.hStdError=child
                si.lpAttributeList=C.cast(attrs,H)
                command=C.create_unicode_buffer(subprocess.list2cmdline([str(a) for a in argv]))
                block=C.create_unicode_buffer("\0".join(k+"="+v for k,v in sorted(env.items(),
                    key=lambda item:item[0].upper()))+"\0\0")
                check()
                self.check(self.k.CreateProcessW(str(argv[0]),command,None,None,True,
                    0x4|0x80000|DETACHED_PROCESS|0x400|(1 if debug else 0),block,str(cwd),C.byref(si),C.byref(pi)),"CreateProcess suspended")
                transfer.callback(self.close,pi.hProcess)
                transfer.callback(rollback)
                temporary.callback(self.close,pi.hThread)
                check()
                self.assign(job,pi.hProcess);assigned=True
                check()
                prepare(pi.hProcess,pi.dwProcessId)
                for index,(h,raw) in enumerate(parent):
                    fd=msvcrt.open_osfhandle(h,os.O_BINARY|(os.O_WRONLY if index==0 else os.O_RDONLY))
                    raw.pop_all()
                    try:stream=os.fdopen(fd,"wb" if index==0 else "rb",buffering=0)
                    except BaseException:
                        os.close(fd)
                        raise
                    transfer.callback(stream.close)
                    streams.append(stream)
                # The deadline never waits for this call. Assignment precedes
                # the final check, so expiry racing ResumeThread owns the child.
                check()
                require(self.k.ResumeThread(pi.hThread)==1,"unexpected ResumeThread result")
                check()
            check()
            transfer.pop_all()
            return pi.hProcess,pi.dwProcessId,streams


def private_directory(path):
    """Create NEW protected owner-only DACL, inherited by build/peer descendants."""
    api=WinAPI();path=Path(path)
    require(path.is_absolute() and path.parent.is_dir() and not path.exists(),"new private directory required")
    token=H();sid=W.LPWSTR();sd=H()
    try:
        api.check(api.a.OpenProcessToken(api.k.GetCurrentProcess(),8,C.byref(token)),"OpenProcessToken")
        size=DWORD();api.a.GetTokenInformation(token,1,None,0,C.byref(size))
        buf=C.create_string_buffer(size.value)
        api.check(api.a.GetTokenInformation(token,1,buf,size,C.byref(size)),"TokenUser")
        user=C.cast(buf,C.POINTER(TOKEN_USER)).contents
        api.check(api.a.ConvertSidToStringSidW(user.Sid,C.byref(sid)),"user SID")
        sddl="O:"+sid.value+"D:P(A;OICI;FA;;;"+sid.value+")"
        api.check(api.a.ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl,1,C.byref(sd),None),"private DACL")
        sa=SA(C.sizeof(SA),sd,False)
        api.check(api.k.CreateDirectoryW(str(path),C.byref(sa)),"CreateDirectory private")
        verify_private_directory(path,api,expected_sid=user.Sid)
    finally:
        if sd:api.k.LocalFree(sd)
        if sid:api.k.LocalFree(C.cast(sid,H))
        if token:api.close(token)


class ACLSIZE(C.Structure):
    _fields_=[("AceCount",DWORD),("AclBytesInUse",DWORD),("AclBytesFree",DWORD)]


def verify_private_directory(path,api=None,expected_sid=None):
    """Read back exact owner, protected DACL and sole user full-control ACE."""
    api=api or WinAPI();owner=H();dacl=H();descriptor=H();token=H();token_buf=None
    api._bind(api.a,"GetNamedSecurityInfoW",[W.LPWSTR,C.c_int,DWORD,C.POINTER(H),H,
        C.POINTER(H),H,C.POINTER(H)],DWORD)
    api._bind(api.a,"GetSecurityDescriptorControl",[H,C.POINTER(W.WORD),C.POINTER(DWORD)],W.BOOL)
    api._bind(api.a,"GetAclInformation",[H,H,DWORD,C.c_int],W.BOOL)
    api._bind(api.a,"GetAce",[H,DWORD,C.POINTER(H)],W.BOOL)
    api._bind(api.a,"EqualSid",[H,H],W.BOOL)
    try:
        if expected_sid is None:
            api.check(api.a.OpenProcessToken(api.k.GetCurrentProcess(),8,C.byref(token)),"readback token")
            size=DWORD();api.a.GetTokenInformation(token,1,None,0,C.byref(size))
            token_buf=C.create_string_buffer(size.value)
            api.check(api.a.GetTokenInformation(token,1,token_buf,size,C.byref(size)),"readback TokenUser")
            expected_sid=C.cast(token_buf,C.POINTER(TOKEN_USER)).contents.Sid
        result=api.a.GetNamedSecurityInfoW(str(Path(path)),1,1|4,C.byref(owner),None,
            C.byref(dacl),None,C.byref(descriptor))
        require(result==0 and owner and dacl,"private ACL readback failed")
        api.check(api.a.EqualSid(owner,expected_sid),"private owner mismatch")
        control=W.WORD();revision=DWORD()
        api.check(api.a.GetSecurityDescriptorControl(descriptor,C.byref(control),C.byref(revision)),"DACL control")
        require(control.value&0x1000,"private DACL not protected")
        info=ACLSIZE();api.check(api.a.GetAclInformation(dacl,C.byref(info),C.sizeof(info),2),"ACL information")
        require(info.AceCount==1,"private DACL unexpected principal")
        ace=H();api.check(api.a.GetAce(dacl,0,C.byref(ace)),"private ACE")
        require(C.c_ubyte.from_address(ace.value).value==0 and
            C.c_ubyte.from_address(ace.value+1).value&3==3 and
            DWORD.from_address(ace.value+4).value==0x1f01ff,"private DACL permissions")
        api.check(api.a.EqualSid(H(ace.value+8),expected_sid),"private ACE user mismatch")
        return dict(owner_only=True,protected=True,inherit_files=True,inherit_directories=True)
    finally:
        if descriptor:api.k.LocalFree(descriptor)
        if token:api.close(token)


class DebugBroker:
    """Own creation/debug events on the creating thread; gate *all descendants*.

    DEBUG_PROCESS delivers CREATE_PROCESS_DEBUG_EVENT before child user code. The
    child already inherited the outer Job; attach the nested peer Job before
    ContinueDebugEvent. No debugger memory reads, injection or product hooks.
    All arms use this same supervision; it is disclosed in the run scope.
    """
    def __init__(self,owner,start=True):
        self.owner=owner;self.api=owner.api;self.requests=queue.Queue()
        self.active=set();self.awaiting_roots={};self.initial_breakpoint=set()
        self.error=None;self.errors=[]
        self.stop=threading.Event();self.thread=threading.Thread(target=self._run,daemon=True)
        # Serializes queue admission and ownership handoff only, never I/O,
        # callbacks or deadline termination. Dispatch-only probes borrow a Job.
        self.gate=threading.Lock()
        self.job=owner.job
        if start:
            self.job=self.api.duplicate(owner.job)
            try:self.thread.start()
            except BaseException:
                self.api.close(self.job)
                raise

    def check(self):
        require(self.error is None,"debug creation broker failed")
        require(not self.stop.is_set() and self.thread.is_alive(),"debug broker stopped")
        self.owner.check_admission()

    def spawn(self,argv,env,cwd,role="worker"):
        # Reply carries only a PID. Even an abandoned reply cannot strand
        # handles: the broker has already transferred them into Job custody.
        reply=queue.Queue(maxsize=1)
        with self.gate:
            self.check()
            self.requests.put_nowait((argv,env,cwd,role,reply))
        while True:
            self.check()
            try:pid=reply.get(timeout=.01)
            except queue.Empty:continue
            self.check()
            return pid

    def _create(self,argv,env,cwd,role,reply):
        def prepare(handle,pid):
            self.api.debug_kill_on_exit()
            self.check()
            ident=self.api.identity(handle)
            image=ident["image"].casefold()
            require(image in self.owner.images and file_hash(ident["image"])==self.owner.images[image],
                    "root image binding")
            require(pid in self.api.members(self.job),"root Job membership mismatch")
            require(pid not in self.active and pid not in self.awaiting_roots,"duplicate root")
            self.awaiting_roots[pid]=ident

        self.check()
        h,pid,streams=self.api.spawn_suspended(argv,env,cwd,self.job,debug=True,
                                               check=self.check,prepare=prepare)
        try:
            ident=self.awaiting_roots[pid]
            public=self.owner.public_identity(ident,self.owner.images[ident["image"].casefold()])
            self.owner.publish(pid,dict(handle=h,role=role,identity=public,peer_job=None,streams=streams))
        except BaseException:
            self.owner.release(h,streams=streams)
            raise
        reply.put_nowait(pid)

    def _exit(self,pid):
        require(pid in self.active,"unknown debug exit")
        self.active.remove(pid)

    def _event(self,event):
        pid=event.dwProcessId;kind=event.dwDebugEventCode
        if kind==3:
            info=event.u.CreateProcessInfo
            root=self.awaiting_roots.pop(pid,None)
            duplicate=pid in self.active
            self.active.add(pid)
            if info.hFile:self.api.close(info.hFile)
            require(not duplicate,"duplicate debug creation")
            if root is None:
                self.owner.gate_peer_before_execution(pid,info.hProcess)
            else:
                require(self.api.identity(info.hProcess)==root,"root debug identity mismatch")
                self.check()
        elif kind==6:
            if event.u.LoadDllFile:self.api.close(event.u.LoadDllFile)
        elif kind==5:self._exit(pid)
        elif kind==1:
            code=event.u.Exception.ExceptionRecord.ExceptionCode
            initial=(code==0x80000003 and event.u.Exception.dwFirstChance and
                pid not in self.initial_breakpoint)
            if not initial:return 0x80010001  # preserve application exceptions
            self.initial_breakpoint.add(pid)
        return 0x10002

    def _fault(self,exc,pid=None,kind=None):
        self.errors.append(type(exc).__name__)
        if self.error is None:
            self.error=exc
            self.owner.debug_failure=dict(pid=pid,event=kind,error_class=type(exc).__name__)

    def _dispatch(self,event):
        try:status=self._event(event)
        except BaseException as exc:
            self._fault(exc,event.dwProcessId,event.dwDebugEventCode)
            # No finally-continue: failure of the exact kill must leave the
            # debuggee stopped until debugger thread exit (kill-on-exit).
            try:self.api.terminate(self.job)
            except BaseException as kill:
                self.owner.debug_failure["terminate_error"]=type(kill).__name__
                raise
            status=0x10002
        self.api.debug_continue(event,status)

    def _stop(self):
        with self.gate:
            self.stop.set()
            while True:
                try:self.requests.get_nowait()
                except queue.Empty:break
            if threading.current_thread() is not self.thread and self.thread.is_alive():
                self.requests.put_nowait(None)  # wake an idle creator

    def _run(self):
        try:
            while not self.stop.is_set() or self.active or self.awaiting_roots:
                busy=bool(self.active or self.awaiting_roots)
                try:request=self.requests.get(block=not busy)
                except queue.Empty:request=None
                if request is not None:
                    self._create(*request)
                    request=None
                if self.active or self.awaiting_roots:
                    event=self.api.debug_event(5)
                    if event is not None:self._dispatch(event)
        except BaseException as exc:
            failed=self.error is not None
            self._fault(exc)
            if not failed:
                try:self.api.terminate(self.job)
                except BaseException as kill:
                    self.owner.debug_failure["terminate_error"]=type(kill).__name__
                    self._fault(kill)
        finally:
            self._stop()
            # This is the last use of the duplicate, even after a join timeout.
            try:self.api.close(self.job)
            except BaseException as exc:self._fault(exc)

    def close(self):
        self._stop()
        self.thread.join(timeout=1)
        require(not self.thread.is_alive(),"debug broker did not drain owned process exits")
        require(self.error is None,"debug broker fault")


class OwnedJob:
    class ReceiptBroker(DebugBroker):
        """Snapshot owned files on EXIT_PROCESS, before the wait can release D.

        Never acquire the observation/reap or Guard lock on this thread. The
        caller's independently duplicated Job termination path stays separate.
        """
        def _exit(self,pid):
            super()._exit(pid)
            if pid in self.owner.registered:
                try:self.owner.on_exit(self.owner,pid)
                finally:self.owner.registered.remove(pid)

    def __init__(self,images,affinity=None,api=None,process_bytes=None,peer_bytes=None,
                 peer_root=None,peer_sha256=None,on_create=None,on_exit=None):
        require((on_create is None)==(on_exit is None),"paired peer receipt callbacks required")
        self.on_create=on_create;self.on_exit=on_exit;self.registered=set()
        self.api=api or WinAPI()
        require(getattr(self.api,"debug_tree",False),"pre-execution descendant gating is mandatory")
        self.affinity=affinity or self.api.affinity()
        self.process_bytes=process_bytes or LIMITS["process_bytes"]
        self.peer_bytes=peer_bytes or LIMITS["peer_bytes"]
        self.images={str(Path(p).resolve()).casefold():v for p,v in images.items()}
        self.peer_root=Path(peer_root).resolve() if peer_root else None
        self.peer_sha256=peer_sha256
        self.processes={};self.events=[];self.lock=threading.RLock()
        self.peak=0;self.closed=False;self.stopping=False;self._guard=None
        self.pending=queue.SimpleQueue();self.claimed=set();self.debug_failure=None
        self.cleanup_origin=None
        self.job=self.api.job(self.affinity,self.process_bytes,LIMITS["job_bytes"])
        try:self.debugger=self.ReceiptBroker(self) if on_create else DebugBroker(self)
        except BaseException:
            self.api.close(self.job)
            raise
    def public_identity(self,ident,image_hash):
        if self.on_create is None:return ident
        return dict(created=ident["created"],image_sha256=image_hash,
                    path_sha256=digest(ident["image"].encode("utf8")))
    def check_admission(self):
        # Read-only. Guard.check() can enter fail/reap and must NOT run here.
        g=self._guard
        if g is not None:
            now=g.clock()
            require(not g.hard_fired and now<g.deadline,"hard-deadline")
            require(now<g.phase_deadline,"phase-deadline")
            require(not g.reason and not g.stop.is_set(),g.reason or "guard stopped")
        require(not self.stopping and not self.closed,"Job stopped")

    def spawn(self,argv,env,cwd,role="worker"):
        with self.lock:self.debugger.check()
        pid=self.debugger.spawn(argv,env,cwd,role)
        with self.lock:
            self.debugger.check()
            self._adopt()
            return pid,self.processes[pid]["streams"]

    def release(self,h,nested=None,streams=()):
        from contextlib import ExitStack
        with ExitStack() as cleanup:
            if nested is not None:cleanup.callback(self.api.close,nested)
            cleanup.callback(self.api.close,h)
            for stream in streams:
                if not stream.closed:cleanup.callback(stream.close)

    def publish(self,pid,process):
        # Single producer (the broker). Seal the mailbox against teardown
        # atomically, including a callback returning after a failed join.
        with self.debugger.gate:
            self.debugger.check()
            require(pid not in self.claimed,"duplicate debug-owned process identity")
            self.claimed.add(pid)
            if self.on_create and process["peer_job"] is not None:self.registered.add(pid)
            self.pending.put((pid,process))

    def gate_peer_before_execution(self,pid,debug_handle):
        self.debugger.check()
        require(pid not in self.claimed,"duplicate debug-owned peer")
        owned=self.api.owned(self.debugger.job,pid)
        nested=None
        try:
            ident=self.api.identity(owned)
            require(self.api.identity(debug_handle)==ident,"debug/owned handle identity mismatch")
            peer_path=Path(ident["image"]).resolve()
            copied=(self.peer_root is not None and peer_path.is_relative_to(self.peer_root)
                and self.peer_sha256 is not None)
            expected=self.images.get(str(peer_path).casefold(),self.peer_sha256 if copied else None)
            require(expected is not None and file_hash(peer_path)==expected,"debug-gated peer image mismatch")
            nested=self.api.job(self.affinity,self.peer_bytes,LIMITS["job_bytes"])
            self.api.assign(nested,owned)
            require(self.api.members(nested)==[pid],"nested Job membership mismatch")
            snapshot=self.api.snapshot(owned)
            require(not snapshot["exited"] and
                    max(snapshot[k] for k in ("rss","peak_rss","commit","peak_commit"))<=self.peer_bytes,
                    "pre-execution peer memory cap or early exit")
            if self.on_create is not None:
                require(copied,"unowned peer path")
                parent_pid=self.api.parent_pid(owned,pid)
                require(parent_pid in self.debugger.active,"inactive native peer parent")
                self.debugger.check()
                self.on_create(self,pid,dict(ident,parent_pid=parent_pid))
                ident=dict(self.public_identity(ident,expected),parent_pid=parent_pid)
            self.publish(pid,dict(handle=owned,role="peer",identity=ident,peer_job=nested,last=snapshot))
        except BaseException:
            self.release(owned,nested)
            raise

    def _adopt(self):
        while True:
            try:pid,process=self.pending.get_nowait()
            except queue.Empty:break
            self.processes[pid]=process
            if process["peer_job"] is None:
                self.events.append(dict(event="assigned-before-resume",pid=pid,
                                        role=process["role"],**process["identity"]))
            else:
                self.events.append(dict(event="peer-gated-before-execution",pid=pid,**process["identity"]))

    def observe(self):
        with self.lock:
            if self.closed:return []
            self._adopt()
            require(self.debugger.error is None,"debug creation/limit monitor fault")
            ids=self.api.members(self.job)
            # Unknown members are stopped at CREATE_PROCESS_DEBUG_EVENT. The
            # broker applies the nested hard limit and queues an owned handle
            # before permitting user code; no post-start polling-only fallback.
            total=0;resident=0
            for pid,process in self.processes.items():
                # A signalled process cannot execute further. Keep its exact
                # handle through reap and re-read final counters there too.
                if process.get("last",{}).get("exited"):continue
                snap=self.api.snapshot(process["handle"]);process["last"]=snap
                cap=self.peer_bytes if process["role"]=="peer" else self.process_bytes
                require(max(snap["rss"],snap["peak_rss"],snap["commit"],snap["peak_commit"])<=cap,
                        "owned process memory cap")
                total+=snap["commit"];resident+=snap["rss"]
            peak=self.api.job_peak(self.job);self.peak=max(self.peak,peak,total,resident)
            require(self.peak<=LIMITS["job_bytes"],"owned Job memory cap")
            return ids
    def peer_cycles(self):
        with self.lock:
            self.observe()
            return sum(p["last"]["cycles"] for p in self.processes.values() if p["role"]=="peer")
    def retired_peer(self,pid,identity):
        with self.lock:
            require(not self.closed and not self.stopping,"retired Job")
            process=self.processes[pid]
            require(process["role"]=="peer" and process["identity"]==identity,"unowned native process")
            require(pid not in self.registered and self.debugger.error is None and
                    self.api.members(process["peer_job"])==[],"nested peer not retired")
            last=process["last"]
            require(last["exited"] and last["exit_code"]==0 and last["cycles"]>0,
                    "native peer exit/cycles absent")
            return last["cycles"]
    def exited(self,pid):
        with self.lock:
            p=self.processes[pid]
            return p["last"] if self.closed else self.api.snapshot(p["handle"])
    def evidence(self):
        with self.lock:
            require(not self.closed,"Job closed")
            self._adopt()
            return dict(affinity=self.affinity,peak_job_bytes=self.peak,events=list(self.events),
                peer_creation_gating="debug-event-before-execution",
                debug_failure=self.debug_failure,
                processes=[dict(pid=pid,role=p["role"],identity=p["identity"],
                    last=p.get("last",{})) for pid,p in self.processes.items()],
                members=self.api.members(self.job))
    def _cleanup_fault(self,errors,exc):
        errors.append(type(exc).__name__)
        if self.cleanup_origin is None and self._guard is not None:
            self.cleanup_origin=self._guard._origin(exc)

    def _finalize(self,p,errors,until):
        nested=p["peer_job"]
        try:
            # An empty Job and a drained debugger do not signal process handles.
            # Charge all final samples to the same post-termination drain window.
            while True:
                p["last"]=self.api.snapshot(p["handle"])
                if p["last"]["exited"]:break
                left=until-time.monotonic()
                require(left>0,"owned process not signalled")
                time.sleep(min(.002,left))
        except BaseException as exc:self._cleanup_fault(errors,exc)
        if nested is not None:
            try:require(self.api.members(nested)==[],"nested Job not empty")
            except BaseException as exc:self._cleanup_fault(errors,exc)
        try:self.release(p["handle"],nested,p.pop("streams",()))
        except BaseException as exc:self._cleanup_fault(errors,exc)

    def reap(self,forced=False,grace=.15):
        with self.lock:
            if self.closed:
                require(self.last_reap["final_members"]==[] and not self.last_reap["errors"],
                        "Job cleanup/accounting failure")
                return self.last_reap
            with self.debugger.gate:self.stopping=True
            errors=[];remaining=[];final=None;until=0.0
            try:before=self.evidence()
            except BaseException as exc:
                self._cleanup_fault(errors,exc)
                before={"error_class":type(exc).__name__}
            try:
                deadline=time.monotonic()+(0 if forced else grace)
                while self.api.members(self.job) and time.monotonic()<deadline:time.sleep(.002)
                remaining=self.api.members(self.job)
                if forced or remaining:self.api.terminate(self.job)
                until=time.monotonic()+1
                while self.api.members(self.job) and time.monotonic()<until:time.sleep(.002)
                final=self.api.members(self.job)
            except BaseException as exc:
                self._cleanup_fault(errors,exc)
                try:self.api.terminate(self.job)
                except BaseException as inner:errors.append(type(inner).__name__)
            finally:
                try:self.debugger.close()
                except BaseException as exc:
                    errors.append(type(exc).__name__)
                    errors.extend(self.debugger.errors)
                self._adopt()
                if self.registered:errors.append("unretired-peer")
                for p in self.processes.values():self._finalize(p,errors,until)
                try:self.api.close(self.job)
                except BaseException as exc:errors.append(type(exc).__name__)
                self.closed=True
            self.last_reap=dict(before=before,forced=forced,orphans=remaining,final_members=final,
                closed=True,errors=errors,final_processes=[dict(pid=pid,role=p["role"],
                    identity=p["identity"],last=p.get("last",{})) for pid,p in self.processes.items()])
            require(final==[] and not errors,"Job cleanup/accounting failure")
            return self.last_reap


class Guard:
    """Independent watchdog; it does not wait for blocked protocol operations."""
    # Windows Python 3.12 monotonic() has coarse ticks. Match the QPC wall clock.
    def __init__(self,store,seconds=115,clock=time.perf_counter):
        self.store=store;self.clock=clock;self.started=clock();self.deadline=self.started+seconds
        self.phase_deadline=self.deadline;self.phase="startup";self.jobs=[]
        self.reason=None;self.failure=None;self.reaps=[];self.context={};self.ticks=0;self.stop=threading.Event()
        self.monitor_origin=None
        self.lock=threading.RLock();self.deadline_handles=[];self.hard_fired=False
        # This fence protects publication/transfer only. Never hold it across a
        # Job call, clock callback, monitor lock, serialization or filesystem I/O.
        self._fence = threading.Lock()
        self.hard_receipt = self.hard_write_error = None
        self._kill_complete = self._write_claimed = False
        self._terminate_errors, self._close_errors = [], []
        self.thread=threading.Thread(target=self._watch,daemon=True)
        self.hard_thread=threading.Thread(target=self._hard_timer,args=(seconds,),daemon=True)
        self.thread.start();self.hard_thread.start()

    @property
    def context(self):
        return self._context

    @context.setter
    def context(self, value):
        # Worker publishes safe request metadata by replacement. Freeze it here,
        # never in the timer; oversized metadata leaves a bounded witness.
        data = compact(value)
        self._context = (json.loads(data) if len(data) <= 4096 else
                         {"metadata_bytes": len(data), "metadata_sha256": digest(data)})

    def add(self,job):
        api = job.api
        try:
            if isinstance(job,OwnedJob):
                # Bind cancellation before publication. Never take this lock
                # under _fence or from the independent hard timer.
                with job.lock:
                    job.check_admission()
                    require(job._guard is None,"Job already published")
                    job._guard=self
                    handle=api.duplicate(job.job)
            else:
                handle=api.duplicate(job.job)
        except BaseException:
            job.reap(forced=True)  # caller has not received this Job yet
            raise
        now = self.clock()
        with self._fence:
            if self.hard_fired or now >= self.deadline:
                self.reason = self.reason or "hard-deadline"
            elif now >= self.phase_deadline:
                self.reason = self.reason or "phase-deadline"
            if not self.reason and not self.stop.is_set():
                self.deadline_handles.append((api, handle))
                self.jobs.append(job)
                return
            reason = self.reason or "guard stopped"
        # Expiry/abort/drain won publication. Never hand this Job to a worker.
        try:
            api.terminate(handle)
        finally:
            try:
                api.close(handle)
            finally:
                job.reap(forced=True)
        raise Invalid(reason)

    def _close_duplicates(self, handles):
        for api, handle in handles:
            try:
                api.close(handle)
            except BaseException as exc:
                self._close_errors.append(type(exc).__name__)

    def _hard_timer(self, seconds):
        # Charge thread startup to the original absolute deadline. The timer
        # never visits the store, monitor, process locks or receipt writer.
        if self.stop.wait(max(0, min(seconds, self.deadline - self.clock()))):
            return
        elapsed = self.clock() - self.started
        with self._fence:
            if self.hard_fired or self.stop.is_set():
                return
            handles, self.deadline_handles = self.deadline_handles, []
            self.hard_receipt = dict(schema=1, status="incomplete", reason="hard-deadline",
                phase=self.phase, elapsed_s=elapsed, owned_jobs=len(handles),
                monitor_ticks=self.ticks, active_request=self._context)
            self.hard_fired = True
            self.reason = self.reason or "hard-deadline"
        # Attempt every exact duplicate before even the first CloseHandle.
        for api, handle in handles:
            try:
                api.terminate(handle)
            except BaseException as exc:
                self._terminate_errors.append(type(exc).__name__)
        self._close_duplicates(handles)
        with self._fence:
            self._kill_complete = True

    def _publish_hard(self):
        # Monitor or drained controller only. No success claim on blocked I/O.
        with self._fence:
            if not self._kill_complete or self._write_claimed:
                return
            self._write_claimed = True
        try:
            receipt = dict(self.hard_receipt, terminate_errors=self._terminate_errors,
                           close_errors=self._close_errors)
            self.store.failure(receipt, name="hard-deadline.json")
        except BaseException as exc:
            self.hard_write_error = type(exc).__name__

    def _hard_watch(self,seconds):
        # Cooperative expiry: the monitor may reach the deadline first. Both
        # contenders transfer the same handle list at most once.
        self._hard_timer(seconds)
        self._publish_hard()

    def _stop_threads(self):
        self.stop.set();self.thread.join(timeout=1);self.hard_thread.join(timeout=1)
        with self._fence:
            handles, self.deadline_handles = self.deadline_handles, []
        self._close_duplicates(handles)
        require(not self.thread.is_alive() and not self.hard_thread.is_alive(),"watchdog did not stop")
        self._publish_hard()
        require(not self._terminate_errors and not self._close_errors, "deadline handle failure")
    def phase_start(self,name,seconds):
        self.check()
        with self.lock:self.phase=name;self.phase_deadline=min(self.deadline,self.clock()+seconds)
    @staticmethod
    def _failure_job(evidence):
        # Current membership + a commitment to the entire pre-reap snapshot.
        # Do not duplicate retired peers' identity, event and counter tables.
        if 'processes' not in evidence and 'events' not in evidence:
            return evidence
        return dict(members=evidence.get('members'), peak_job_bytes=evidence.get('peak_job_bytes'),
                    process_count=len(evidence.get('processes', ())),
                    event_count=len(evidence.get('events', ())), debug_failure=evidence.get('debug_failure'),
                    sha256=digest(compact(evidence)))

    @staticmethod
    def _failure_cleanup(record, error):
        before = record.get('before', {})
        processes = record.get('final_processes', ())
        return dict(forced=record.get('forced'), closed=record.get('closed'),
                    orphans=record.get('orphans'), final_members=record.get('final_members'),
                    process_count=len(processes), peers=sum(p['role']=='peer' for p in processes),
                    errors=record.get('errors', []), reap_error=error,
                    before_error=before.get('error_class'), debug_failure=before.get('debug_failure'),
                    sha256=digest(compact(record)))

    def fail(self,reason):
        with self.lock:
            if self.failure is not None:return
            with self._fence:
                self.reason=self.reason or reason
                reason=self.reason
            owned=[]
            for job in self.jobs:
                if not job.closed:
                    try:owned.append(self._failure_job(job.evidence()))
                    except BaseException as exc:owned.append({"evidence_error":type(exc).__name__})
            self.failure=dict(schema=1,status="incomplete",reason=reason,phase=self.phase,
                elapsed_s=self.clock()-self.started,monitor_ticks=self.ticks,jobs=owned,
                active_request=dict(self.context))
            if self.monitor_origin is not None:self.failure["monitor_origin"]=self.monitor_origin
            if reason=="phase-deadline":
                # The pre-reap receipt must precede reap, but a stalled disk must
                # not postpone termination. Use each admitted Job's primary under
                # its reap lock. The independent timer keeps its own duplicate.
                for job in self.jobs:
                    if job.closed or not hasattr(job,"api"):continue
                    try:
                        with getattr(job,"lock",self.lock):
                            if not job.closed:job.api.terminate(job.job)
                    except BaseException as exc:
                        self.failure.setdefault("phase_terminate_errors",[]).append(type(exc).__name__)
            try:self.store.failure(self.failure)
            except BaseException as exc:self.failure["evidence_write_error"]=type(exc).__name__
            # Finish every attempted reap before formatting its public summary.
            records=[]
            for job in self.jobs:
                if job.closed:
                    last=getattr(job,'last_reap',None)
                    if last and (last.get('errors') or last.get('final_members') != [] or last.get('orphans')):
                        records.append((last,None))
                    continue
                try:
                    record=job.reap(forced=True)
                    self.reaps.append(record)  # complete private preflight evidence
                    records.append((record,None))
                except BaseException as exc:
                    error=type(exc).__name__
                    self.failure['reap_error']=error
                    records.append((getattr(job,'last_reap',None) or {},error))
            try:
                value=dict(reason=reason,reaps=[self._failure_cleanup(r,e) for r,e in records],
                           evidence_write_error=self.failure.get('evidence_write_error'),
                           hard_write_error=self.hard_write_error,
                           receipt_errors=dict(getattr(self.store,'failure_errors',{})))
                self.store.failure(value,name="failure-cleanup.json")
            except BaseException as exc:self.failure["cleanup_evidence_error"]=type(exc).__name__
    def tick(self):
        if self.hard_fired or self.clock()>=self.deadline:
            self._hard_watch(0)
            self.fail("hard-deadline")
            return
        if self.clock()>=self.phase_deadline:self.fail("phase-deadline");return
        self.store.check()
        with self.lock:
            for job in self.jobs:
                if not job.closed:job.observe()
            self.ticks+=1
    def _origin(self,exc):
        # Preserve the failing check, not its exception text, paths or locals.
        modules={"cua_wrapper_perf_common":"common","cua_wrapper_perf_win":"win",
                 "cua_wrapper_perf":"runner","__main__":"runner"}
        site="unknown"
        tb=exc.__traceback__
        while tb is not None:
            frame=tb.tb_frame
            module=modules.get(frame.f_globals.get("__name__"))
            if module and frame.f_code.co_name!="require":
                if not (module=="win" and frame.f_code.co_name=="check" and site!="unknown"):
                    site=f"{module}:{tb.tb_lineno}"
            tb=tb.tb_next
        def number(value):
            return value if type(value) is int and 0<=value<2**63 else None
        phase=self.phase if self.phase in ("startup","calibration","timing","allocation","diagnostics","finalize") else "other"
        origin=dict(site=site,phase=phase,event_id=number(self.context.get("event_id")),
                    errno=number(getattr(exc,"errno",None)),winerror=number(getattr(exc,"winerror",None)))
        rows=getattr(exc,"job_query",None)
        if type(rows) is tuple and 1<=len(rows)<=7:
            for i,row in enumerate(rows):
                if (type(row) is not tuple or len(row)!=6 or row[0]!=64*2**i
                        or type(row[0]) is not int or type(row[1]) is not bool
                        or type(row[5]) is not int or not all(v is None or
                            type(v) is int and 0<=v<=0xffffffff for v in row[2:])):
                    return origin
                if row[1]:
                    if row[2] is not None or any(type(v) is not int for v in row[3:5]):return origin
                elif type(row[2]) is not int or row[3:5]!=(None,None):return origin
            origin["job_query"]=[list(row) for row in rows]
        return origin

    def _raise_failure(self):
        error=Invalid(self.reason)
        if self.monitor_origin is not None:
            error.add_note("monitor origin: "+compact(self.monitor_origin).decode("ascii"))
        raise error

    def _watch(self):
        while not self.stop.wait(.005):
            try:self.tick()
            except BaseException as exc:
                message=str(exc)
                reason=("artifact-cap" if message=="artifact cap" else
                        "memory-cap" if "memory cap" in message or "peer exceeded cap" in message else
                        "monitor-fault:"+type(exc).__name__)
                if self.monitor_origin is None:self.monitor_origin=self._origin(exc)
                self.fail(reason)
    def check(self):
        if self.reason:self._raise_failure()
        if self.clock()>=min(self.deadline,self.phase_deadline):
            self.tick()
            if self.reason:self._raise_failure()
    def finish(self):
        self.check();self._stop_threads();self.check()
        require(self.ticks>0,"watchdog never observed progress")
        return dict(elapsed_s=self.clock()-self.started,monitor_ticks=self.ticks,
                    artifact_peak_bytes=self.store.peak,reason=self.reason)
    def abort(self,reason):
        try:
            self.fail(reason)
        finally:
            self._stop_threads()


def preflight_child(mode,root):
    """Hosted-only authored child/grandchild, never product/driver code."""
    root=Path(root)
    if mode=="normal":return 0
    if mode=="grandchild":time.sleep(30);return 0
    if mode=="tree":
        child=subprocess.Popen([sys.executable,"-B",str(Path(__file__).with_name("cua_wrapper_perf.py")),
            "--_preflight-child","grandchild",str(root)],stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,creationflags=DETACHED_PROCESS)
        # LF commits the entire PID; no transient filename for the artifact scan to race.
        data=f"{child.pid}\n".encode("ascii")
        with (root/"grandchild.pid").open("xb") as f:
            require(f.write(data)==len(data),"short grandchild marker")
        time.sleep(30);return 0
    if mode=="memory":
        (root/"memory-attempt.json").write_bytes(compact({"attempt_bytes":70*MIB}))
        try:
            memory=bytearray(70*MIB)
            for at in range(0,len(memory),4096):memory[at]=1
        except MemoryError:return 86
        time.sleep(30);return 87
    if mode=="artifact":
        target=root/"nested";target.mkdir()
        with (target/"growth.bin").open("wb") as f:
            for _ in range(600):f.write(b"x"*16384);f.flush();time.sleep(.01)
        time.sleep(30);return 0
    raise Invalid("unknown internal preflight mode")


def _preflight_pid(store):
    from cua_wrapper_perf_common import _ordinary
    store._root()
    marker=store.root/"grandchild.pid"
    try:st=marker.lstat()
    except FileNotFoundError:return None
    _ordinary(st)
    with marker.open("rb") as f:data=f.read(12)  # DWORD, LF and overflow byte
    require(len(data)<=11,"oversized grandchild marker")
    if not data.endswith(b"\n"):return None  # Not yet published, even if the prefix is numeric.
    digits=data[:-1]
    require(digits.isdigit() and not digits.startswith(b"0") and int(digits)<=0xffffffff,
            "invalid grandchild marker")
    return int(digits)


def _preflight_sample(job,guard,pid,child,witness):
    # Serialize adoption, snapshots and nested handle use with reap. The hard
    # timer can still kill via its duplicate at any point in this sample.
    with job.lock:
        if guard.reason is not None:return witness
        try:ids=job.observe()
        except Invalid as exc:
            # The expected hard kill can retire members during this live sample.
            # Do not credit it: only a prior live witness may reach strict cleanup.
            if (guard.reason=="hard-deadline" and guard.hard_fired and
                    str(exc)=="Job member inventory cap"):
                return witness
            raise
        if guard.reason is not None:return witness
        root=job.processes[pid]
        peer=job.processes.get(child)
        if peer is None and witness is None:return None  # Broker may still be gating.
        require(peer is not None and peer["role"]=="peer" and peer["peer_job"] is not None and
                root["role"]=="worker" and root["peer_job"] is None and
                root["identity"]["image"].casefold()==peer["identity"]["image"].casefold(),
                "wrong preflight process identity")
        nested=job.api.members(peer["peer_job"])
        if guard.reason is not None:return witness
        require(pid in ids and child in ids and nested==[child] and
                not root["last"]["exited"] and not peer["last"]["exited"],
                "preflight tree not live in owned Jobs")
        live={pid:("worker",dict(root["identity"])),child:("peer",dict(peer["identity"]))}
        if witness is None:
            job.check_admission()  # Never establish first proof after expiry.
            return live
        require(witness==live,"preflight process identity changed")
        return witness


def _preflight_exits(cleanup,witness):
    # A clean OwnedJob._finalize also proves the nested Job empty before close.
    require(witness and cleanup["forced"] and cleanup["closed"] and not cleanup["errors"] and
            cleanup["final_members"]==[],"missing live preflight tree or forced cleanup")
    pending=witness.copy()
    for process in cleanup["final_processes"]:
        last=process["last"]
        require(pending.pop(process["pid"],None)==(process["role"],process["identity"]) and
                last["exited"] and last["exit_code"]==124,"preflight tree not terminated by watchdog")
    require(not pending,"missing preflight exit")


def hosted_preflight(root):
    """Hosted Win32 lifetime/cap probes; mechanism tests substitute the API boundary."""
    from cua_wrapper_perf_common import ArtifactStore,read_json
    root=Path(root);root.mkdir(exist_ok=False)
    python=Path(sys.executable).resolve();images={str(python):file_hash(python)}
    checks={}
    for mode in ("normal","tree","memory","artifact","monitor"):
        store=ArtifactStore(root/mode)
        class ProbeStore:
            armed=injected=False
            def check(self):
                if mode=="monitor" and self.armed:
                    if guard.reason is None:self.injected=True
                    raise RuntimeError("authored monitor failure")
                store.check()
            def failure(self,value,**kw):store.failure(value,**kw)
            @property
            def peak(self):return store.peak
            @property
            def root(self):return store.root
        probe=ProbeStore();job=OwnedJob(images,process_bytes=64*MIB if mode=="memory" else None)
        job.api.member_diagnostics=True
        guard=Guard(probe,seconds=2 if mode=="tree" else 12)
        guard.add(job)
        streams=[];pid=None;exit_code=None
        try:
            child_mode="tree" if mode=="monitor" else mode
            pid,streams=job.spawn([str(python),"-B",str(Path(__file__).with_name("cua_wrapper_perf.py")),
                "--_preflight-child",child_mode,str(store.root)],dict(os.environ),store.root)
            streams[0].close()
            child=witness=None
            while guard.reason is None:
                state=job.exited(pid)
                if state["exited"]:
                    # Guard publishes the reason before terminating or reaping.
                    if guard.reason is not None and state["exit_code"]==124:break
                    exit_code=state["exit_code"]
                    if mode in ("normal","memory"):
                        while guard.ticks==0:time.sleep(.005);guard.check()
                        break
                    raise Invalid("preflight child exited before intended fault")
                if child_mode=="tree":
                    if child is None:child=_preflight_pid(store)
                    if child is not None:
                        witness=_preflight_sample(job,guard,pid,child,witness)
                        if mode=="monitor" and witness:probe.armed=True
                time.sleep(.005)
            if guard.reason:
                guard.fail(guard.reason);guard._stop_threads()
                require(bool(guard.reaps),"preflight fault did not reap")
                required={"failure.json","failure-cleanup.json"}
                if mode=="tree":required.add("hard-deadline.json")
                require(store.published==required and not store.failure_errors and not guard.hard_write_error
                        and not guard.failure.get("reap_error"),"preflight failure evidence missing")
                cleanup=guard.reaps[-1]
            else:
                guard.finish();cleanup=job.reap()
                store.finish()
            observed=witness is not None
            if child_mode=="tree":
                _preflight_exits(cleanup,witness)
                require(_preflight_pid(store)==child,"grandchild marker changed")
            check=dict(reason=guard.reason,exit_code=exit_code,final_members=cleanup["final_members"],
                monitor_ticks=guard.ticks,observed_grandchild=observed,
                nested_observed=(store.root/"nested"/"growth.bin").is_file(),
                attempt_bytes=read_json(store.root/"memory-attempt.json")["attempt_bytes"] if mode=="memory" else 0,
                evidence_sha256=digest(compact(cleanup)),peak_bytes=job.peak)
            require(check["final_members"]==[] and check["monitor_ticks"]>0,"preflight monitor/cleanup")
            if mode=="normal":require(exit_code==0 and guard.reason is None,"normal preflight failed")
            if mode=="memory":require(exit_code==86 and guard.reason is None,"hard memory limit not observed")
            if mode=="tree":require(guard.reason=="hard-deadline" and observed,"tree deadline not observed")
            if mode=="artifact":require(guard.reason=="artifact-cap" and check["nested_observed"] and
                not guard.failure.get("evidence_write_error"),"artifact monitor not observed/capped")
            if mode=="monitor":require(guard.reason=="monitor-fault:RuntimeError" and probe.injected and
                observed,"monitor fault not observed")
            checks[mode]=check
        except BaseException as exc:
            # The private probe tree is never uploaded. Preserve only bounded
            # check locations and numeric codes, not exception text or paths.
            try:
                guard.abort("preflight-incomplete")
                if not job.closed:job.reap(forced=True)
            finally:
                broker=job.debugger.error
                print(compact(dict(probe=mode,origin=guard._origin(exc),
                      monitor=guard.monitor_origin,cleanup=job.cleanup_origin,
                      broker=guard._origin(broker) if broker is not None else None)).decode("ascii"),flush=True)
            raise
        finally:
            for stream in streams:
                if not stream.closed:stream.close()
        # Never enumerate past an unchecked reparse point or remove unknown files.
        store.clean_probe(mode)
    root.rmdir()
    return dict(status="passed",checks=checks,scope="authored Win32 Job/monitor probes, not driver/performance")
