//! Native settings for the current profile. Apply validates a merged settings
//! record and commits only the controls edited on this page.
use crate::i18n::tr;
use crate::appearance::text;
use super::{Mercury, Message, settings::View, ui};
use mercury_engine::settings::{MemoryProvider, PERSONALITIES, ProfileSettings};
use mercury_library::{ArchiveFilter,CatalogSnapshot,Library,SessionQuery,SessionSource,SessionSummary};
use iced::{Alignment, Element, Fill, Task, widget::{button,column,container,pick_list,row,text_input,Space}};
use std::{collections::BTreeMap,path::{Path,PathBuf},process::Child};
#[cfg(target_os = "macos")]
use std::process::Command;

#[derive(Clone,Copy,PartialEq,Eq)]
enum Kind { Text, Count, Check, Personality, Directory }
#[derive(Clone, Copy)]
struct Field { page:View, key:&'static str, label:&'static str, description:&'static str, kind:Kind }
const fn field(page:View,key:&'static str,label:&'static str,description:&'static str,kind:Kind)->Field{Field{page,key,label,description,kind}}
const FIELDS:&[Field]=&[
    field(View::Chat,"personality","Personality","Default assistant style for new sessions.",Kind::Personality),
    field(View::Chat,"timezone","Timezone","Timezone for the agent and local clock. Leave blank for the system default.",Kind::Text),
    field(View::Workspace,"default_directory","Default project folder","Working directory for new chats outside a selected project.",Kind::Directory),
    field(View::Workspace,"file_read_max_chars","File read character limit","Maximum characters returned by one file read.",Kind::Count),
    field(View::Memory,"memory_enabled","Agent notes","Keep agent notes in MEMORY.md.",Kind::Check),
    field(View::Memory,"memory_char_limit","Memory character limit","Maximum combined length of agent memory entries.",Kind::Count),
    field(View::Memory,"user_profile_enabled","User notes","Keep preference notes in USER.md.",Kind::Check),
    field(View::Memory,"user_char_limit","User profile character limit","Maximum combined length of user profile entries.",Kind::Count),
    field(View::Memory,"memory_write_approval","Ask before saving notes","Review agent edits to Markdown notes before saving. Manual mode always asks.",Kind::Check),
    field(View::Safety,"redact_secrets","Redact secrets","Mask detected credentials in text sent to the model.",Kind::Check),
    field(View::Safety,"approval_timeout","Approval timeout","Seconds to wait for a response before declining a tool request.",Kind::Count),
    field(View::Safety,"mcp_reload_confirm","Confirm MCP reloads","Ask before an MCP reload, which makes a conversation re-send its full prompt.",Kind::Check),
    field(View::Safety,"checkpoints_enabled","Filesystem checkpoints","Create rollback snapshots before approved native file writes.",Kind::Check),
    field(View::Safety,"checkpoint_max_snapshots","Checkpoint retention","Maximum retained file snapshots (1–100).",Kind::Count),
    field(View::Advanced,"clock_tools","System clock","Allow Mercury to request the local time tool.",Kind::Check),
    field(View::Advanced,"file_tools","File tools","Allow Mercury to request directory listing, search, read and write tools.",Kind::Check),
    field(View::Advanced,"skill_tools","Skills","Allow Mercury to discover and read workspace skills.",Kind::Check),
    field(View::Advanced,"memory_tool","Memory tools","Allow built-in note writes and tools from the selected memory provider.",Kind::Check),
    field(View::Advanced,"web_tools","Exa web tools","Allow Mercury to search and extract public web content using this profile's Exa key pool.",Kind::Check),
    field(View::Advanced,"mcp_tools","MCP tools","Connect to the configured MCP server and offer its tools to Mercury.",Kind::Check),
    field(View::Advanced,"plugin_auto_update","Update plugins automatically","Each time Mercury starts and once a day, refresh the plugin catalog, show newly published plugins and move installed plugins to the newest versions in the catalog. Plugins you switched off stay off.",Kind::Check),
    field(View::Advanced,"max_turns","Maximum iterations","Maximum tool-call rounds per agent turn.",Kind::Count),
    field(View::Advanced,"prompt_cache_ttl","Prompt cache lifetime","auto, 5m or 1h. Auto keeps routines on 5 minutes and moves a chat to 1 hour after its first pause longer than 5 minutes.",Kind::Text),
    field(View::Advanced,"audio_input","Audio attachments","auto, native or text. Auto sends an attached audio clip to models listed as accepting audio, native sends it to any model whose API carries audio, and text never sends it.",Kind::Text),
    field(View::Advanced,"tool_output_bytes","Maximum output bytes","Size limit for each tool result.",Kind::Count),
    field(View::Advanced,"tool_output_lines","Maximum output lines","Line limit for tool output.",Kind::Count),
    field(View::Advanced,"tool_output_line_length","Maximum line length","Character limit for each line of tool output.",Kind::Count),
    #[cfg(target_os="macos")]
    field(View::Advanced,"keep_awake","Keep computer awake","Prevent idle system sleep while Mercury is open.",Kind::Check),
    field(View::Sessions,"auto_archive","Auto-archive inactive sessions","Automatically archive inactive sessions. Pinned chats stay in your session list.",Kind::Check),
    field(View::Sessions,"auto_archive_days","Days of inactivity","How long to wait before archiving an inactive chat.",Kind::Count),
];
#[derive(Clone,Debug)]
pub(super) enum Action {
    Approval(&'static str),
    SetMemoryProviderId(String),
    MemoryProvidersLoaded(PathBuf, uuid::Uuid, Result<serde_json::Value, String>),
    MemoryProviderSet(PathBuf, uuid::Uuid, Result<serde_json::Value, String>),
    Set(&'static str,String,View), Edit(&'static str,String),Apply(View),Browse,DirectoryChosen(Result<Option<PathBuf>,String>),
    Restore(String),RestoreDone(String,Result<serde_json::Value,String>),Delete(String),DeleteDone(String,Result<serde_json::Value,String>),CancelDelete,ConfirmDelete,Maintain,MaintainDone(Result<serde_json::Value,String>),
}
#[derive(Default)]
pub(super) struct State {
    pub saved:ProfileSettings,
    /// Another agent's settings, edited from this window: its keep-awake belongs to its own window.
    passive:bool,
    edits:BTreeMap<&'static str,String>,
    pub archive:Vec<SessionSummary>,
    pub feedback:Option<Result<String,String>>,
    inventory_request: Option<uuid::Uuid>,
    pub(super) memory_save: Option<ProviderSave>,
    memory_inventory: Option<serde_json::Value>,
    delete:Option<String>,
    awake:Option<Child>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct Choice(&'static str, &'static str);
impl Choice {
    fn selected(options: &[Self], id: &str) -> Option<Self> {
        options.iter().find(|choice| choice.0 == id).copied()
    }
}
impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(tr(self.1)) }
}
#[derive(Clone, PartialEq, Eq)]
struct MemoryChoice { id:String, label:String }
impl std::fmt::Display for MemoryChoice { fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result { f.write_str(&self.label) } }

pub(super) fn load_memory_providers(app:&mut Mercury)->Task<Message>{
    let Some(root) = app.library.as_ref().map(|library| library.root().to_owned()) else {
        return Task::none();
    };
    let request = uuid::Uuid::new_v4();
    app.profile_settings.inventory_request = Some(request);
    if super::profiles::using_owner_library(app) {
        let config=app.config.clone(); let request_root=root.clone();
        return Task::perform(super::local_gateway::catalog_request(request_root,config,"memory.providers",serde_json::json!({})),
            move |result| Message::ProfileSetting(Action::MemoryProvidersLoaded(root.clone(), request, result)));
    }
    let Ok(conn)=app.chat_connection() else{return Task::none()};
    Task::perform(
        async move { conn.request("memory.providers", serde_json::json!({})).await },
        move |result| Message::ProfileSetting(Action::MemoryProvidersLoaded(root.clone(), request, result)),
    )
}
pub(super) type ProviderSave = (uuid::Uuid, Option<uuid::Uuid>);

impl Drop for State{fn drop(&mut self){self.release_awake();}}
impl State {
    fn receive_inventory(&mut self, result: Result<serde_json::Value, String>, saved: bool) {
        match result {
            Ok(value) => {
                if let Some(id) = value["selected"].as_str()
                    && let Ok(provider) = MemoryProvider::from_id(id)
                {
                    self.saved.memory_provider = provider;
                }
                self.memory_inventory = Some(value);
                if saved {
                    self.feedback = Some(Ok(tr("Memory provider saved.").into()));
                }
            }
            Err(error) => {
                if !saved { self.inventory_request = None; }
                self.feedback = Some(Err(error));
            }
        }
    }

    fn memory_selector(&self, choices: Vec<MemoryChoice>, selected: Option<MemoryChoice>) -> Element<'static, Message> {
        if self.memory_save.is_some() {
            return text(tr("Saving…")).size(13).width(165).into();
        }
        pick_list(choices, selected, |choice| Message::ProfileSetting(Action::SetMemoryProviderId(choice.id)))
            .width(165).text_size(13).padding([7, 10]).into()
    }

    fn memory_choices(&self) -> (Vec<MemoryChoice>, Option<MemoryChoice>) {
        use MemoryProvider::{Auto, External, Notes, Off};
        let saved = &self.saved;
        let saved_id = saved.memory_provider.as_id();
        let selected_id = saved_id.as_ref();
        let mut options:Vec<MemoryChoice> = if let Some(providers)=self.memory_inventory.as_ref().and_then(|v|v["providers"].as_array()) {
            providers.iter().filter_map(|provider| {
                let id=provider["id"].as_str()?;
                if id == "reliquary" { return None; }
                let label=provider["label"].as_str().unwrap_or(id);
                Some(MemoryChoice{id:id.to_owned(),label:if provider["status"]=="unavailable" {crate::tr_format!("{label} (unavailable)", "{label}（不可用）", "{label}（無法使用）")} else {label.to_owned()}})
            }).collect()
        } else {
            let builtins = [Auto, Notes, External, Off];
            builtins.into_iter().map(|p| {
                let id = p.as_id().into_owned();
                MemoryChoice { label: tr(&id).to_owned(), id }
            }).collect()
        };
        if selected_id != "reliquary" && !options.iter().any(|option|option.id==selected_id) {options.push(MemoryChoice{id:selected_id.to_owned(),label:selected_id.to_owned()});}
        let selected = options.iter().find(|option| option.id == selected_id).cloned();
        (options, selected)
    }

    fn release_awake(&mut self){if let Some(mut child)=self.awake.take(){let _=child.kill();let _=child.wait();}}
    fn sync_awake(&mut self)->Result<(),String>{
        if self.passive {return Ok(());}
        #[cfg(target_os="macos")]
        if self.saved.keep_awake && self.awake.is_none(){
            self.awake=Some(Command::new("/usr/bin/caffeinate").args(["-i","-w",&std::process::id().to_string()]).spawn().map_err(|e|e.to_string())?);return Ok(());
        }
        if !self.saved.keep_awake {self.release_awake();}
        Ok(())
    }
    /// Another agent's settings, read from its folder for its agent page.
    pub fn load_for_agent(root:&Path)->Self{Self::load_with(root,true)}
    pub fn load(root:&Path)->Self{Self::load_with(root,false)}
    fn load_with(root:&Path,passive:bool)->Self{
        let mut state=Self::default(); state.passive=passive;
        match ProfileSettings::load(root) {
            Ok(saved)=>{
                state.saved=saved;
            }
            Err(e)=>state.feedback=Some(Err(e.to_string())),
        }
        if let Err(e)=state.sync_awake(){state.feedback=Some(Err(e));}
        state
    }

    /// The archive list from the one shared catalog snapshot the sidebar also reads.
    pub fn archived(&mut self,catalog:&CatalogSnapshot){
        match catalog.list_sessions(&SessionQuery{archive:ArchiveFilter::Archived,..Default::default()}){
            Ok(archive)=>self.archive=archive,Err(e)=>self.feedback=Some(Err(e.to_string())),
        }
    }
    fn value(&self,f:&Field)->String{
        if let Some(v)=self.edits.get(f.key){return v.clone();}
        let v=serde_json::to_value(&self.saved).unwrap_or_default();
        match &v[f.key] {serde_json::Value::Null=>String::new(),serde_json::Value::String(s)=>s.clone(),other=>other.to_string()}
    }
    fn apply(&mut self,page:View,profile:&Library)->Result<(),String>{
        let mut changes=serde_json::Map::new();
        for f in FIELDS.iter().filter(|f|f.page==page){
            let Some(entry)=self.edits.get(f.key) else{continue;};
            let entry=entry.trim();
            changes.insert(f.key.to_string(),match f.kind {
                Kind::Count=>serde_json::json!(entry.parse::<u64>().map_err(|_|crate::tr_format!("Enter a whole number for {}.", "请为“{}”输入整数。", "請為「{}」輸入整數。",tr(f.label)))?),
                Kind::Check=>serde_json::json!(entry.parse::<bool>().map_err(|_|tr("Invalid setting"))?),
                Kind::Directory if entry.is_empty()=>serde_json::Value::Null,
                Kind::Directory=>{let path=super::expand_path(entry).canonicalize().map_err(|_|tr("Choose an existing project folder"))?;
                    if !path.is_dir(){return Err(tr("Choose a project folder").into())}serde_json::json!(path)}
                _=>serde_json::json!(entry),
            });
        }
        let next=ProfileSettings::update(profile,&changes).map_err(|e|format!("{e:#}"))?;
        self.saved=next;self.edits.retain(|k,_|!FIELDS.iter().any(|f|f.key==*k && f.page==page));
        self.sync_awake()
    }
}
#[cfg(test)]
fn effective_route<'a, T>(pending: Option<Option<&'a T>>, saved: Option<&'a T>) -> Option<&'a T> {
    match pending { Some(route) => route, None => saved }
}
pub(super) fn update(app:&mut Mercury,action:Action)->Task<Message>{
    match action {
        Action::SetMemoryProviderId(id) => return set_memory_provider(app,id),
        action => return update_other(app,action),
    }
}
fn set_memory_provider(app:&mut Mercury,id:String)->Task<Message>{
    if app.profile_settings.memory_save.is_some() {
        // Ignore a second event from a picker that is now disabled.
        return Task::none();
    }
    let Some(root) = app.library.as_ref().map(|library| library.root().to_owned()) else {
        return Task::none();
    };
    let request = uuid::Uuid::new_v4();
    app.profile_settings.memory_save = Some((request, app.profile_settings.inventory_request));
    if super::profiles::using_owner_library(app) {
        let config=app.config.clone(); let request_root=root.clone();
        return Task::perform(super::local_gateway::catalog_request(request_root,config,"memory.provider.set",serde_json::json!({"provider":id})),
            move |result| Message::ProfileSetting(Action::MemoryProviderSet(root.clone(), request, result)));
    }
    let Ok(conn)=app.chat_connection() else {
        app.profile_settings.memory_save = None;
        app.profile_settings.feedback = Some(Err(tr("The profile gateway is unavailable.").into()));
        return Task::none();
    };
    Task::perform(
        async move { conn.request("memory.provider.set", serde_json::json!({"provider":id})).await },
        move |result| Message::ProfileSetting(Action::MemoryProviderSet(root.clone(), request, result)),
    )
}
fn finish_memory_save(
    app: &mut Mercury,
    request: uuid::Uuid,
    result: Result<serde_json::Value, String>,
) -> Task<Message> {
    let Some((_, before)) = app.profile_settings.memory_save.take_if(|(active, _)| *active == request)
        else { return Task::none() };
    // Only a successful write supersedes earlier reads. Recheck a racing reopen after the write.
    let refresh = result.is_ok() && before != app.profile_settings.inventory_request;
    if result.is_ok() {
        app.profile_settings.inventory_request = None;
    }
    app.profile_settings.receive_inventory(result, true);
    if refresh { load_memory_providers(app) } else { Task::none() }
}
/// The settings the page shows: the viewed agent's on its agent page, else this window's.
fn settings(app:&Mercury)->&State{ super::profiles::owner_settings(app).unwrap_or(&app.profile_settings) }

fn update_other(app:&mut Mercury,action:Action)->Task<Message>{
    let Some(lib)=app.library.clone() else{return Task::none()};
    let state=&mut app.profile_settings;
    match action {
        Action::Approval(mode) => {
            let changes = serde_json::Map::from_iter([("approval_mode".to_owned(), serde_json::json!(mode))]);
            match ProfileSettings::update(&lib, &changes) {
                Ok(saved) => {
                    state.saved = saved;
                    state.feedback = Some(Ok(tr("Approval mode saved.").into()));
                    if !super::profiles::owner_active(app) && !app.chat.is_remote() {
                        return app.refresh_approval(true);
                    }
                }
                Err(error) => {
                    state.feedback = Some(Err(format!("{error:#}")));
                    app.error(tr("Could not save the approval mode."));
                }
            }
        }
        Action::MemoryProvidersLoaded(root, request, result)
            if root == lib.root() && state.inventory_request == Some(request) =>
        {
            state.receive_inventory(result, false);
        }
        Action::MemoryProviderSet(root, request, result) if root == lib.root() => {
            return finish_memory_save(app, request, result);
        }
        Action::MemoryProvidersLoaded(..) | Action::MemoryProviderSet(..) => {}
        Action::SetMemoryProviderId(_) => unreachable!(),
        // Switches and pickers save on change, as the original's autosave does.
        Action::Set(key,value,page)=>{state.edits.insert(key,value);return update(app,Action::Apply(page));}
        Action::Edit(key,value)=>{state.edits.insert(key,value);state.feedback=None;}
        Action::Apply(page)=>{
            let result=state.apply(page,&lib);let applied=result.is_ok();state.feedback=Some(result.map(|_|tr("Settings saved").into()));
            if applied && page==View::Sessions{return update(app,Action::Maintain)}
        }
        Action::Browse=>return Task::perform(async {tokio::task::spawn_blocking(|| super::choose_folder(super::picker::choose)).await.map_err(|e|e.to_string()).and_then(|r|r)},|r|Message::ProfileSetting(Action::DirectoryChosen(r))),
        Action::DirectoryChosen(Ok(Some(folder)))=>return update(app,Action::Edit("default_directory",folder.display().to_string())),
        Action::DirectoryChosen(Err(e))=>state.feedback=Some(Err(e)),
        Action::DirectoryChosen(Ok(None))=>{}
        Action::Maintain=>{
            if state.saved.auto_archive {
                let profile_root=lib.root().to_path_buf();
                let provider=app.config.clone();
                let days=state.saved.auto_archive_days;
                let current_session_id=app.current.as_ref().map(|s|s.id.clone());
                return Task::perform(async move {
                    super::local_gateway::catalog_request(
                        profile_root,provider,"catalog.archive_inactive",
                        serde_json::json!({"days":days,"current_session_id":current_session_id}),
                    ).await
                },|result|Message::ProfileSetting(Action::MaintainDone(result)));
            }
            app.refresh_sessions();
            app.refresh_archived_settings();
        }
        Action::MaintainDone(result)=>{
            if let Err(error)=result{state.feedback=Some(Err(error));}
            app.refresh_sessions();
            app.refresh_archived_settings();
        }
        Action::Restore(id)=>{
            if lib.session(&id).is_ok_and(|summary|summary.source==SessionSource::Native) {
                let profile_root=lib.root().to_path_buf();
                let provider=app.config.clone();
                let message_id=id.clone();
                return Task::perform(async move {
                    super::local_gateway::catalog_request(
                        profile_root,provider,"catalog.session.set",
                        serde_json::json!({"session_id":id,"archived":false}),
                    ).await
                },move|result|Message::ProfileSetting(Action::RestoreDone(message_id,result)));
            }
            state.feedback=Some(lib.set_archived(&id,false).map(|_|tr("Session restored").into()).map_err(|e|e.to_string()));
            app.refresh_sessions();app.refresh_archived_settings();
        }
        Action::RestoreDone(id,result)=>{
            let succeeded=result.is_ok();
            state.feedback=Some(result.map(|_|tr("Session restored").into()));
            if succeeded && let Ok(summary)=lib.session(&id)
                && app.current.as_ref().is_some_and(|current|current.id==id) { app.current=Some(summary); }
            app.refresh_sessions();app.refresh_archived_settings();
        }
        Action::Delete(id)=>state.delete=Some(id),
        Action::CancelDelete=>state.delete=None,
        Action::ConfirmDelete=>if let Some(id)=state.delete.take(){
            if lib.session(&id).is_ok_and(|summary|summary.source==SessionSource::Native) {
                let profile_root=lib.root().to_path_buf();
                let provider=app.config.clone();
                let message_id=id.clone();
                return Task::perform(async move {
                    super::local_gateway::catalog_request(
                        profile_root,provider,"catalog.session.delete",
                        serde_json::json!({"session_id":id}),
                    ).await
                },move|result|Message::ProfileSetting(Action::DeleteDone(message_id,result)));
            }
            state.feedback=Some(lib.delete_archived(&id).map_err(|e|e.to_string()).map(|()|{
                let pending=lib.pending_memory_deletions().is_ok_and(|pending|pending.contains(&id));
                deleted_message(pending).into()
            }));
            app.refresh_sessions();app.refresh_archived_settings();
        },
        Action::DeleteDone(_id,result)=>{
            state.feedback=Some(result.map(|reply|deleted_message(reply["memory_synced"]==false).into()));
            app.refresh_sessions();app.refresh_archived_settings();
        }
    }
    Task::none()
}

fn deleted_message(cleanup_pending:bool)->&'static str {
    if cleanup_pending {tr("Chat deleted. Cleanup pending.")} else {tr("Session deleted")}
}



pub(super) fn view(app:&Mercury,page:View)->Element<'_,Message>{
    let p=ui::palette(app.dark);let state=settings(app);
    let title=match page {View::Chat=>tr("Behavior"),View::Workspace=>tr("Projects & files"),View::Memory=>tr("Persistent memory"),View::Safety=>tr("Approvals"),View::Advanced=>tr("Runtime & tool output"),View::Sessions=>tr("Sessions"),_=>""};
    let dark=app.dark;
    let mut body=column![super::settings::section_title(title,dark)].spacing(8);
    let mut rows=Vec::new();
    if page == View::Safety {
        let modes = super::statusbar::APPROVAL_MODES.map(|(id, label, _)| Choice(id, label));
        let selected = Choice::selected(&modes, &state.saved.approval_mode);
        let selector = pick_list(modes, selected,
            |mode| Message::ProfileSetting(Action::Approval(mode.0)))
            .width(165).text_size(13).padding([7, 10]);
        rows.push(super::settings::card_row(tr("Approval mode"), tr("Choose when this profile asks before running a tool."), selector.into(), dark));
    }
    if page == View::Memory {
        use MemoryProvider::{Auto, External, Notes, Off, Reliquary};
        let saved = &state.saved;
        let (options, selected) = state.memory_choices();
        let id = saved.memory_provider.as_id();
        let entry = state.memory_inventory.as_ref()
            .and_then(|v| v["providers"].as_array())
            .and_then(|rows| rows.iter().find(|row| row["id"].as_str() == Some(id.as_ref())));
        let unavailable = entry.is_some_and(|row| row["status"] == "unavailable");
        let description = match &saved.memory_provider {
            Auto => tr("Use this profile’s Markdown notes."),
            Reliquary => tr("Choose a supported memory provider for this profile."),
            Notes => tr("Store agent and user notes in this profile’s Markdown files."),
            External if !saved.external_memory_connector =>
                tr("In Capabilities > Connectors, configure your MCP server and select \"Use as external memory provider\"."),
            External if !saved.mcp_tools || !saved.memory_tool =>
                tr("Enable both MCP tools and Memory tools in Advanced to use the external provider."),
            External => tr("Use the designated MCP tools alongside enabled notes. Notes are not sent to MCP automatically."),
            Off => tr("Turn off persistent memory for this profile."),
            MemoryProvider::Plugin(_) if unavailable => tr("The selected memory provider is unavailable."),
            MemoryProvider::Plugin(_) => tr("Use the selected Python provider alongside enabled notes. It can receive committed note changes."),
        };
        rows.push(super::settings::card_row(tr("Memory provider"), description, state.memory_selector(options, selected), dark));
        if let Some(reason)=entry.and_then(|row| row["reason"].as_str()) {
            rows.push(super::settings::card_row(tr("Provider status"), reason, Space::new().into(), dark));
        }
    }
    for f in FIELDS.iter().filter(|f|f.page==page){
        if page == View::Memory && matches!(state.saved.memory_provider, MemoryProvider::Off | MemoryProvider::Reliquary) {
            continue;
        }
        let key=f.key;let value=state.value(f);
        let control:Element<'_,Message>=match f.kind {
            Kind::Check=>super::settings::switch(value=="true",move|b|Message::ProfileSetting(Action::Set(key,b.to_string(),page)),dark),
            Kind::Personality=>{
                let options=std::iter::once("default".to_owned()).chain(PERSONALITIES.keys().cloned()).collect::<Vec<_>>();
                pick_list(options,Some(value),move|s|Message::ProfileSetting(Action::Set(key,s,page))).width(180).text_size(13).padding([7,10]).into()
            }
            _=>{
                let input=text_input(if key=="timezone"{tr("System default")}else{""},&value).size(13).padding([7,10]).width(if f.kind==Kind::Count{110}else{220})
                .style(super::settings::field_style(dark))
                .on_input(move|s|Message::ProfileSetting(Action::Edit(key,s))).on_submit(Message::ProfileSetting(Action::Apply(page)));
                if f.kind==Kind::Directory {row![input,button(text(tr("Browse…")).size(13)).padding([7,10]).on_press(Message::ProfileSetting(Action::Browse))].spacing(6).into()}else{input.into()}
            }
        };
        rows.push(super::settings::card_row(tr(f.label),tr(f.description),control,dark));
    }
    body=body.push(super::settings::card(rows,dark));
    // Text fields save on Enter; Apply is offered only while one has unsaved edits.
    let dirty=FIELDS.iter().any(|f|f.page==page && matches!(f.kind,Kind::Count|Kind::Text|Kind::Directory) && state.edits.contains_key(f.key));
    if dirty {body=body.push(row![text(tr("Unsaved changes")).size(12).color(p.muted),Space::new().width(Fill),button(text(tr("Save")).size(13)).padding([6,14]).on_press(Message::ProfileSetting(Action::Apply(page)))].align_y(Alignment::Center));}
    if let Some(result)=&state.feedback{body=body.push(match result {Ok(s)=>text(s).color(p.muted),Err(s)=>text(s).color(iced::Color::from_rgb8(194,61,64))}.size(12));}
    if page==View::Workspace {body=body.push(Space::new().height(12)).push(super::project_discovery::view(app));}
    if page==View::Safety {body=body.push(super::checkpoint_ui::view(app));}
    if page==View::Sessions{
        body=body.push(text(tr("Archived sessions")).size(16));
        if state.archive.is_empty(){body=body.push(text(tr("No archived sessions")).size(13).color(p.muted));}
        for chat in &state.archive{
            let (restore,remove)=(chat.id.clone(),chat.id.clone());
            body=body.push(row![text(&chat.title).size(13).width(Fill),
                button(text(tr("Restore")).size(12)).on_press(Message::ProfileSetting(Action::Restore(restore))),
                button(text(tr("Delete…")).size(12)).on_press(Message::ProfileSetting(Action::Delete(remove)))].spacing(6));
            if state.delete.as_ref()==Some(&chat.id) {
                body=body.push(row![text(tr("Permanently delete this archived conversation?")).size(12),
                button(text(tr("Cancel")).size(12)).on_press(Message::ProfileSetting(Action::CancelDelete)),
                button(text(tr("Delete permanently")).size(12)).on_press(Message::ProfileSetting(Action::ConfirmDelete))].spacing(6));
            }
        }
        body=body.push(button(text(tr("Import sessions…")).size(13)).on_press(Message::Navigate(super::Screen::Import)));
    }
    super::settings::settings_content(container(body).width(Fill).into())
}

#[test]
fn selected_workspace_stages_the_default_directory() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let _ = update(&mut app, Action::DirectoryChosen(Ok(Some("work space".into()))));
        assert_eq!(app.profile_settings.edits["default_directory"], "work space");
    });
}

#[cfg(test)]
#[test]
fn a_staged_settings_edit_cannot_be_saved_to_a_reused_name() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let registry = app.library.as_ref().unwrap().registry().unwrap();
        let home = registry.create_profile("work").unwrap().path;
        let profile = Library::open(&home).unwrap();
        let state = &mut app.profile_settings;
        state.edits.insert("timezone", "UTC".into());
        state.apply(View::Chat, &profile).unwrap();
        assert_eq!(ProfileSettings::load(&home).unwrap().timezone, "UTC");
        state.edits.insert("timezone", "Australia/Sydney".into());
        registry.rename_profile("work", "office").unwrap();
        registry.create_profile("work").unwrap();
        assert!(state.apply(View::Chat, &profile).is_err());
        assert!(!home.join("agent-settings.json").exists());
    });
}

#[cfg(test)]
mod switchboard_tests {
    use super::effective_route;

    #[test]
    fn profile_choices_select_by_id_and_display_the_active_language() {
        use super::Choice;
        use crate::i18n::{Language, activate};

        let modes = crate::statusbar::APPROVAL_MODES.map(|(id, label, _)| Choice(id, label));
        let selected = Choice::selected(&modes, "smart").unwrap();
        for (lang, label) in [(Language::Simplified, "智能"), (Language::Traditional, "智慧")] {
            activate(Some(lang));
            assert_eq!(selected.to_string(), label);
            assert_eq!(selected.0, "smart");
            assert!(Choice::selected(&modes, label).is_none());
        }
        activate(None);
        assert_eq!(selected.to_string(), "Smart");
    }


    #[test]
    fn staged_clear_hides_saved_route_and_staged_route_replaces_it() {
        let saved = String::from("saved");
        let pending = String::from("pending");
        assert!(effective_route(Some(None), Some(&saved)).is_none());
        assert_eq!(effective_route(None, Some(&saved)), Some(&saved));
        assert_eq!(effective_route(Some(Some(&pending)), Some(&saved)), Some(&pending));
    }
}

#[cfg(test)]
mod memory_picker_tests {
    use super::*;
    use crate::interaction_tests::{element_texts, isolated_ui_test};
    use serde_json::json;

    fn inventory(status: &str) -> serde_json::Value {
        json!({"selected":"plugin:journal","providers":[
            {"id":"notes","label":"Notes","status":"available"},
            {"id":"plugin:journal","label":"Journal","status":status,
             "reason":(status=="unavailable").then_some("Journal is disabled")}
        ]})
    }

    fn complete(app: &mut Mercury, root: &Path, result: Result<serde_json::Value, String>) {
        let request = app.profile_settings.memory_save.unwrap().0;
        let _ = update(app, Action::MemoryProviderSet(root.to_owned(), request, result));
    }

    #[test]
    fn provider_saves_follow_their_owner_when_switching_pages() {
        use crate::profiles::{self, Action as Profile, Section};
        use std::sync::Arc;
        isolated_ui_test(|| {
            let (mut app, _) = Mercury::new();
            let library = app.library.as_ref().unwrap().clone();
            let agent = library.registry().unwrap().create_profile("writer").unwrap();
            app.screen = crate::Screen::Profiles;
            let _ = app.update(Message::Profile(Profile::Select(profiles::current_name())));
            app.chat.connection = None;
            let _ = app.update(Message::Profile(Profile::Settings(Some(Section::Memory))));
            assert!(app.profile_settings.inventory_request.is_some());
            let chat = app.chat.connection().expect("the current agent uses the chat gateway");
            let other = library.registry().unwrap().create_profile("reader").unwrap();
            let pick = || Message::ProfileSetting(Action::SetMemoryProviderId("plugin:journal".into()));
            let _ = app.update(pick());
            let main = app.profile_settings.memory_save.unwrap().0;
            let _ = app.update(Message::Profile(Profile::Select(agent.name.clone())));
            let memory = || Message::Profile(Profile::Settings(Some(Section::Memory)));
            let _ = app.update(memory());
            assert!(profiles::owner_settings(&app).unwrap().inventory_request.is_some());
            assert!(Arc::ptr_eq(&chat, &app.chat.connection().unwrap()), "listing another agent's providers must keep the chat connection");
            let _ = app.update(pick());
            assert!(Arc::ptr_eq(&chat, &app.chat.connection().unwrap()), "saving another agent's provider must keep the chat connection");
            let first = profiles::owner_settings(&app).unwrap().memory_save.unwrap().0;
            let _ = app.update(Message::ProfileSetting(Action::MemoryProviderSet(
                library.root().to_owned(), main, Ok(inventory("available")))));
            assert!(app.profile_settings.memory_save.is_none());
            let _ = app.update(Message::Profile(Profile::Select(other.name.clone())));
            let _ = app.update(memory());
            assert!(profiles::owner_settings(&app).unwrap().memory_save.is_none());
            // A late reply for an older request must leave the hidden writer's save pending.
            let _ = app.update(Message::ProfileSetting(Action::MemoryProviderSet(
                agent.path.clone(), main, Ok(inventory("available")))));
            let _ = app.update(pick());
            let reader = profiles::owner_settings(&app).unwrap().memory_save.unwrap().0;
            let _ = app.update(Message::Profile(Profile::Select(agent.name)));
            let _ = app.update(memory());
            // The matching reply clears the hidden reader's save without settling the writer's.
            let _ = app.update(Message::ProfileSetting(Action::MemoryProviderSet(
                other.path, reader, Ok(inventory("available")))));
            assert_eq!(profiles::owner_settings(&app).unwrap().memory_save.unwrap().0, first);
            let _ = app.update(Message::Profile(Profile::Settings(None)));
            let _ = app.update(Message::ProfileSetting(Action::MemoryProviderSet(
                agent.path.clone(), first, Ok(inventory("available")))));
            let _ = app.update(memory());
            assert!(profiles::owner_settings(&app).unwrap().memory_save.is_none());
            let _ = app.update(Message::ProfileSetting(Action::SetMemoryProviderId("notes".into())));
            let next = profiles::owner_settings(&app).unwrap().memory_save.unwrap().0;
            assert_ne!(next, first);
            let _ = app.update(Message::ProfileSetting(Action::MemoryProviderSet(
                agent.path, next, Ok(json!({"selected":"notes"})))));
            assert!(profiles::owner_settings(&app).unwrap().memory_save.is_none());
            assert_eq!(profiles::owner_settings(&app).unwrap().saved.memory_provider, MemoryProvider::Notes);
            assert_eq!(app.profile_settings.saved.memory_provider.as_id(), "plugin:journal");
            let _ = app.update(Message::Profile(Profile::Select(other.name)));
            let _ = app.update(memory());
            assert!(profiles::owner_settings(&app).unwrap().memory_save.is_none());
        });
    }

    #[test]
    fn pending_save_disables_the_picker_and_ignores_late_replies() {
        isolated_ui_test(|| {
            let (mut app, _) = Mercury::new();
            let root = app.library.as_ref().unwrap().root().to_owned();
            let _ = update(&mut app, Action::SetMemoryProviderId("plugin:journal".into()));
            let first = app.profile_settings.memory_save.unwrap().0;
            let _ = update(&mut app, Action::SetMemoryProviderId("notes".into()));
            assert_eq!(app.profile_settings.memory_save.unwrap().0, first);
            let (options, selected) = app.profile_settings.memory_choices();
            let labels = element_texts(app.profile_settings.memory_selector(options, selected));
            assert!(labels.iter().any(|label| label == tr("Saving…")));
            complete(&mut app, &root, Ok(inventory("available")));
            assert!(app.profile_settings.memory_save.is_none());
            let _ = update(&mut app, Action::SetMemoryProviderId("notes".into()));
            assert_ne!(app.profile_settings.memory_save.unwrap().0, first);
            let mut notes = inventory("available");
            notes["selected"] = json!("notes");
            complete(&mut app, &root, Ok(notes));
            let _ = update(&mut app, Action::MemoryProviderSet(root, first, Err("late".into())));
            assert_eq!(app.profile_settings.saved.memory_provider, MemoryProvider::Notes);
            assert_eq!(app.profile_settings.feedback, Some(Ok(tr("Memory provider saved.").into())));
        });
    }

    fn reopen(app: &mut Mercury, root: &Path, status: &str) {
        let request = uuid::Uuid::new_v4();
        app.profile_settings.inventory_request = Some(request);
        let _ = update(app, Action::MemoryProvidersLoaded(root.to_owned(), request, Ok(inventory(status))));
    }

    #[test]
    fn reopening_retains_the_provider_and_replaces_its_status() {
        isolated_ui_test(|| {
            let (mut app, _) = Mercury::new();
            let root = app.library.as_ref().unwrap().root().to_owned();
            let earlier = uuid::Uuid::new_v4();
            app.profile_settings.inventory_request = Some(earlier);
            let _ = update(&mut app, Action::SetMemoryProviderId("plugin:journal".into()));
            complete(&mut app, &root, Ok(inventory("available")));
            assert!(app.profile_settings.inventory_request.is_none());
            let _ = update(&mut app, Action::MemoryProvidersLoaded(root.clone(), earlier, Ok(json!({"selected":"notes"}))));
            assert_eq!(app.profile_settings.saved.memory_provider.as_id(), "plugin:journal");

            for status in ["available", "unavailable", "available"] {
                reopen(&mut app, &root, status);
                let (_, selected) = app.profile_settings.memory_choices();
                let choice = selected.unwrap();
                assert_eq!(choice.id, "plugin:journal");
                let missing = status == "unavailable";
                assert_eq!(choice.label, if missing { "Journal (unavailable)" } else { "Journal" });
                let labels = element_texts(view(&app, View::Memory));
                assert_eq!(labels.iter().any(|s| s == "Journal is disabled"), missing);
                assert_eq!(labels.iter().any(|s| s == "The selected memory provider is unavailable."), missing);
                assert_eq!(labels.iter().any(|s| s == "Use the selected Python provider alongside enabled notes. It can receive committed note changes."), !missing);
            }
        });
    }

    #[test]
    fn reopening_during_a_save_refreshes_after_both_completion_orders() {
        isolated_ui_test(|| {
            for read_first in [false, true] {
                let (mut app, _) = Mercury::new();
                let root = app.library.as_ref().unwrap().root().to_owned();
                let _ = update(&mut app, Action::SetMemoryProviderId("plugin:journal".into()));
                let _ = load_memory_providers(&mut app);
                let request = app.profile_settings.inventory_request.unwrap();
                let old = Action::MemoryProvidersLoaded(root.clone(), request, Ok(inventory("available")));
                if read_first {
                    let _ = update(&mut app, old.clone());
                }
                complete(&mut app, &root, Ok(inventory("available")));
                let refresh = app.profile_settings.inventory_request.unwrap();
                assert_ne!(refresh, request);
                let _ = update(&mut app, Action::MemoryProvidersLoaded(root, refresh, Ok(inventory("unavailable"))));
                if !read_first {
                    let _ = update(&mut app, old);
                }
                assert_eq!(app.profile_settings.memory_choices().1.unwrap().label, "Journal (unavailable)");
            }
        });
    }

    #[test]
    fn refused_selection_keeps_the_pending_inventory() {
        isolated_ui_test(|| {
            let (mut app, _) = Mercury::new();
            let root = app.library.as_ref().unwrap().root().to_owned();
            let _ = load_memory_providers(&mut app);
            let read = app.profile_settings.inventory_request.unwrap();
            let _ = update(&mut app, Action::SetMemoryProviderId("plugin:journal".into()));
            complete(&mut app, &root, Err("disabled".into()));
            let _ = update(&mut app, Action::MemoryProvidersLoaded(root, read, Ok(inventory("unavailable"))));
            assert_eq!(app.profile_settings.memory_choices().1.unwrap().label, "Journal (unavailable)");
        });
    }

    #[test]
    fn the_picker_keeps_one_saved_choice_even_without_an_inventory_entry() {
        let mut state = State::default();
        state.saved.memory_provider = MemoryProvider::Notes;
        let (options, selected) = state.memory_choices();
        assert_eq!(selected.unwrap().id, MemoryProvider::Notes.as_id());
        assert_eq!(options.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>(),
            ["auto", "notes", "external", "off"]);
        state.saved.memory_provider = MemoryProvider::Plugin("journal".into());
        let (options, selected) = state.memory_choices();
        assert_eq!(options.len(), 5);
        assert_eq!(selected.unwrap().id, "plugin:journal");
        state.receive_inventory(Ok(json!({"providers":[{"id":"notes"},{"id":"reliquary"}]})), false);
        let (options, selected) = state.memory_choices();
        assert_eq!(options.len(), 2);
        assert_eq!(options[0].label, "notes");
        assert_eq!(selected.unwrap().id, "plugin:journal");
    }

    #[test]
    fn only_the_latest_inventory_for_this_profile_can_change_the_picker() {
        isolated_ui_test(|| {
            let (mut app, _) = Mercury::new();
            let root = app.library.as_ref().unwrap().root().to_owned();
            let _ = load_memory_providers(&mut app);
            let old = app.profile_settings.inventory_request.unwrap();
            let _ = load_memory_providers(&mut app);
            let current = app.profile_settings.inventory_request.unwrap();
            assert_ne!(old, current);
            for (path, id) in [(root.clone(), old), (root.join("other"), current)] {
                let _ = update(&mut app, Action::MemoryProvidersLoaded(path, id, Ok(inventory("available"))));
                assert_eq!(app.profile_settings.inventory_request, Some(current));
            }
            let _ = update(&mut app, Action::SetMemoryProviderId("plugin:journal".into()));
            complete(&mut app, &root.join("other"), Ok(inventory("available")));
            assert_eq!(app.profile_settings.inventory_request, Some(current));
            let _ = update(&mut app, Action::MemoryProvidersLoaded(root.clone(), current, Err("offline".into())));
            assert!(app.profile_settings.inventory_request.is_none());
            assert_eq!(app.profile_settings.feedback, Some(Err("offline".into())));
            complete(&mut app, &root, Ok(inventory("available")));
            assert_eq!(app.profile_settings.feedback, Some(Ok(tr("Memory provider saved.").into())));
            assert_eq!(app.profile_settings.memory_choices().0.len(), 2);
        });
    }

    #[test]
    fn automatic_explains_the_current_build() {
        isolated_ui_test(|| {
            let (mut app, _) = Mercury::new();
            app.profile_settings.saved.memory_provider = MemoryProvider::Auto;
            let labels = element_texts(view(&app, View::Memory));
            let expected = "Use this profile’s Markdown notes.";
            assert!(labels.iter().any(|s| s == expected), "{labels:?}");
        });
    }
}
