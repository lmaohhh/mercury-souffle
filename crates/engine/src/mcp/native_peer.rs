//! Hosted-test-only, dependency-free transcript player; never a product MCP server.
//! Build explicitly with rustc, then set MERCURY_MCP_NATIVE_PEER for the engine tests.
//! All control files are siblings of a unique copied executable. No args/env escape hatch.
use std::{env, fs, io::{self, BufRead, Write}, path::{Path, PathBuf}, thread, time::{Duration, Instant}};

const LIMIT: usize = 8 * 1024 * 1024;

fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn array(values: impl Iterator<Item = String>) -> String {
    format!("[{}]", values.map(|value| quote(&value)).collect::<Vec<_>>().join(","))
}

fn launch(home: &Path) -> io::Result<()> {
    let mut names = env::vars_os().map(|(key, _)| key.to_string_lossy().into_owned()).collect::<Vec<_>>();
    names.sort();
    fs::write(home.join("launch.json"), format!(
        "{{\"args\":{},\"cwd\":{},\"executable\":{},\"environment_names\":{}}}",
        array(env::args().skip(1)), quote(&env::current_dir()?.to_string_lossy()),
        quote(&env::current_exe()?.to_string_lossy()), array(names.into_iter())
    ))
}

struct Recorder {
    home: PathBuf,
    bytes: Vec<u8>,
}

impl Recorder {
    fn read(&mut self, input: &mut impl BufRead) -> io::Result<bool> {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(false);
        }
        if self.bytes.len() + line.len() > LIMIT {
            return Err(io::Error::other("test request trace exceeds 8 MiB"));
        }
        self.bytes.extend_from_slice(line.as_bytes());
        Ok(true)
    }

    fn persist(&self) -> io::Result<()> {
        let mut file = fs::File::create(self.home.join("wire.jsonl"))?;
        file.write_all(&self.bytes)?;
        file.sync_all()
    }

    fn drain(&mut self, input: &mut impl BufRead) -> io::Result<()> {
        while self.read(input)? {}
        self.persist()?;
        fs::write(self.home.join("eof.seen"), b"EOF")
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.persist();
    }
}

fn gate(trace: &Recorder, name: &str) -> io::Result<()> {
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return Err(io::Error::other("invalid test gate"));
    }
    trace.persist()?;
    fs::write(trace.home.join(format!("{name}.ready")), b"accepted")?;
    let deadline = Instant::now() + Duration::from_secs(60);
    while !trace.home.join(format!("{name}.release")).is_file() {
        if Instant::now() >= deadline {
            return Err(io::Error::other("unreleased hosted test gate"));
        }
        thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

fn serve(trace: &mut Recorder, input: &mut impl BufRead, output: &mut impl Write, first: &str) -> io::Result<()> {
    let mut id: u32 = first.parse().map_err(io::Error::other)?;
    let template = fs::read_to_string(trace.home.join("reply.template"))?;
    while trace.read(input)? {
        output.write_all(template.replace("@ID@", &id.to_string()).as_bytes())?;
        output.write_all(b"\n")?;
        output.flush()?;
        id += 1;
    }
    trace.persist()?;
    fs::write(trace.home.join("eof.seen"), b"EOF")
}

fn instruction(line: &str, trace: &mut Recorder, input: &mut impl BufRead, output: &mut impl Write) -> io::Result<()> {
    let (verb, text) = line.split_once(' ').unwrap_or((line, ""));
    match verb {
        "read" => {
            if !trace.read(input)? {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "expected request"));
            }
        }
        "line" => {
            trace.persist()?;
            output.write_all(text.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
        "fragment" => {
            trace.persist()?;
            for part in text.as_bytes().chunks(7) {
                output.write_all(part)?;
                output.flush()?;
                thread::yield_now();
            }
            output.write_all(b"\n")?;
            output.flush()?;
        }
        "raw" => { trace.persist()?; output.write_all(text.as_bytes())?; output.flush()?; }
        "gate" => gate(trace, text)?,
        "wait-eof" => trace.drain(input)?,
        "ignore-eof" => { trace.drain(input)?; thread::sleep(Duration::from_secs(60)); }
        "serve" => serve(trace, input, output, text)?,
        _ => return Err(io::Error::other("unknown test instruction")),
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let binary = env::current_exe()?;
    let home = binary.parent().ok_or_else(|| io::Error::other("no fixture parent"))?;
    launch(home)?;
    let script = fs::read_to_string(home.join("peer.script"))?;
    if script.len() > LIMIT {
        return Err(io::Error::other("test script exceeds 8 MiB"));
    }
    let mut trace = Recorder { home: home.to_owned(), bytes: Vec::new() };
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    for line in script.lines() {
        instruction(line, &mut trace, &mut input, &mut output)?;
    }
    trace.persist()
}
