use super::*;

#[test]
fn refresh_pinned_terminal_migrates_only_recognized_processes_definitions() {
    let [disabled, _] = processes::specs(false);
    let [enabled, _] = processes::specs(true);
    let mut legacy = enabled.clone();
    let paths = &mut legacy["function"]["parameters"]["properties"]["checkpoint_paths"];
    paths["minItems"] = json!(1);
    paths["description"] =
        json!("With workspace checkpoints enabled, select workspace-relative UTF-8 files for a foreground command's rollback.");

    let make = |owner: Option<&str>, spec: Value| {
        let mut owners = std::collections::BTreeMap::new();
        if let Some(owner) = owner {
            owners.insert("terminal".into(), owner.into());
        }
        history::PromptSnapshot {
            system: String::new(),
            host_system: None,
            memory_prompt: None, plugin_prompt: String::new(),
            plugin_references: Vec::new(),
            tools: vec![spec],
            owners,
        }
    };

    // Legacy -> disabled refreshes cleanly.
    let refreshed = refresh_pinned_terminal(make(Some("processes"), legacy.clone()), &make(Some("processes"), disabled.clone()));
    assert_eq!(refreshed.tools[0], disabled);

    // Different owner in snapshot or live is left untouched.
    let foreign_pinned = refresh_pinned_terminal(make(Some("plugin"), legacy.clone()), &make(Some("processes"), disabled.clone()));
    assert_eq!(foreign_pinned.tools[0], legacy);
    let foreign_live = refresh_pinned_terminal(make(Some("processes"), legacy.clone()), &make(Some("plugin"), disabled.clone()));
    assert_eq!(foreign_live.tools[0], legacy);

    // Unrecognized schema is left untouched.
    let mut tampered = enabled.clone();
    tampered["function"]["description"] = json!("tampered");
    let kept = refresh_pinned_terminal(make(Some("processes"), tampered.clone()), &make(Some("processes"), disabled.clone()));
    assert_eq!(kept.tools[0], tampered);
}

#[test]
fn a_tool_with_a_pinned_schema_requires_its_live_owner_and_supported_definition() {
    let pinned = json!({"definition":"pinned"});
    let updated = json!({"definition":"refreshed"});
    assert!(pinned_tool_is_current(Some("stock"), Some(&pinned), Some("stock"), Some(&pinned)));
    assert!(!pinned_tool_is_current(Some("stock"), Some(&pinned), Some("stock"), Some(&updated)));
    assert!(!pinned_tool_is_current(Some("stock"), Some(&pinned), Some("other"), Some(&pinned)));
    assert!(!pinned_tool_is_current(Some("stock"), None, Some("stock"), Some(&pinned)));
    assert!(pinned_tool_is_current(Some("notes"), Some(&pinned), Some("notes"), Some(&updated)));
    assert!(pinned_tool_is_current(Some("delegate"), Some(&pinned), Some("delegate"), Some(&updated)));
    assert!(!pinned_tool_is_current(Some("delegate"), Some(&pinned), Some("delegate"), None));
}

#[test]
fn refresh_pinned_code_execution_adds_removes_and_respects_foreign_owners(){
    let execute=crate::code_execution::spec();let paging=crate::code_execution::output_spec();
    let snapshot=|tools:Vec<Value>,owners:std::collections::BTreeMap<String,String>|history::PromptSnapshot{
        system:String::new(),host_system:None,memory_prompt: None, plugin_prompt:String::new(),plugin_references:Vec::new(),tools,owners
    };
    let empty=snapshot(Vec::new(),std::collections::BTreeMap::new());
    let mut live_owners=std::collections::BTreeMap::new();live_owners.insert("execute_code".into(),"stock".into());live_owners.insert("code_output_read".into(),"stock".into());
    let live=snapshot(vec![execute.clone(),paging.clone()],live_owners);
    let refreshed=refresh_pinned_code_execution(empty,&live);
    assert!(refreshed.tools.contains(&execute));assert!(refreshed.tools.contains(&paging));

    let disabled=snapshot(Vec::new(),std::collections::BTreeMap::new());
    let removed=refresh_pinned_code_execution(refreshed,&disabled);
    assert!(removed.tools.is_empty());assert!(!removed.owners.contains_key("execute_code"));

    let mut foreign_owners=std::collections::BTreeMap::new();foreign_owners.insert("execute_code".into(),"plugin".into());
    let foreign=snapshot(vec![json!({"plugin":"owned"})],foreign_owners);
    let unchanged=refresh_pinned_code_execution(foreign.clone(),&live);
    assert_eq!(unchanged.tools,foreign.tools);assert_eq!(unchanged.owners,foreign.owners);

    let mut foreign_paging_owners=std::collections::BTreeMap::new();foreign_paging_owners.insert("code_output_read".into(),"plugin".into());
    let foreign_paging=snapshot(vec![json!({"plugin":"paging-owned"})],foreign_paging_owners);
    let unchanged_paging=refresh_pinned_code_execution(foreign_paging.clone(),&live);
    assert_eq!(unchanged_paging.tools,foreign_paging.tools);assert_eq!(unchanged_paging.owners,foreign_paging.owners);
}

#[test]
fn model_tool_availability_rechecks_a_pinned_stock_tool_setting() {
    let profile = tempfile::tempdir().unwrap();
    let session = Session::open(profile.path()).unwrap();
    let call = ToolCall {
        id: "clock".into(),
        name: "get_current_time".into(),
        arguments: "{}".into(),
    };
    let spec = json!({"type":"function","function":{"name":"get_current_time"}});
    let live = history::PromptSnapshot {
        system: String::new(),
        host_system: None,
        memory_prompt: None, plugin_prompt: String::new(),
        plugin_references: Vec::new(),
        tools: vec![spec.clone()],
        owners: std::collections::BTreeMap::from([(call.name.clone(), "stock".into())]),
    };
    let availability = || ModelToolAvailability {
        call: &call,
        owner: live.owners.get(&call.name),
        spec: Some(&spec),
        live: &live,
        live_spec: Some(&spec),
        external: None,
        external_tool: None,
        python_tool: None,
        current_python: false,
        memory_eligible: false,
        clarify: false,
        attachment_tool: false,
        retention: None,
        ego: None,
        native_tools: &[],
        bot_dm: false,
        #[cfg(feature = "warlock")]
        warlock: None,
    };

    assert!(session.model_tool_available(availability()));
    let mut current = settings::ProfileSettings::default();
    current.clock_tools = false;
    std::fs::write(
        profile.path().join("agent-settings.json"),
        serde_json::to_vec(&current).unwrap(),
    )
    .unwrap();
    assert!(!session.model_tool_available(availability()));
}
