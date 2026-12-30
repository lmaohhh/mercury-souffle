//! Transition from a real generic Save, not an already-matching managed owner.
use super::*;

async fn session_reply(task: Task<Message>) -> Message {
    let mut stream = iced_runtime::task::into_stream(task).expect("owned ACK must synchronize its selected session");
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(action) = stream.next().await {
            if let iced_runtime::Action::Output(message) = action
                && matches!(&message, Message::Gateway(_, remote::Update::Configured(..)))
            { return message; }
        }
        panic!("managed Save did not synchronize the selected session");
    }).await.unwrap()
}

fn managed_draft(app: &mut Mercury) {
    let _ = app.update(Message::Models(Action::Preset(Preset::CliProxyApi)));
    app.config.base_url = "http://127.0.0.1:2/v1".into();
    app.config.model = "managed-ui-model".into();
    app.config.api_key = "managed-ui-client-fixture".into();
    let mut options = mercury_engine::cliproxyapi::CliproxyApiOptions::default();
    options.management_api_key = "managed-ui-admin-fixture".into();
    app.config.cliproxyapi = Some(std::sync::Arc::new(options));
    app.config.validate().unwrap();
}

#[test]
fn endpoint_protocol_generic_active_then_managed_save_selection_and_cancel_use_native_authority() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
            let (mut app, _directory, store) = app_with_store();
            app.config.api_key = "generic-ui-fixture".into();
            let host = local_owner(&mut app).await;
            let connection = app.chat.connection.as_ref().unwrap().clone();
            let root = app.library.as_ref().unwrap().root().to_owned();
            let active = EndpointStore::open(&root.join("providers")).unwrap();
            let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
            let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Messages))));
            let generic = provider_reply(app.update(Message::Models(Action::SaveEndpoint))).await;
            assert!(matches!(&generic, Message::Models(Action::ProviderPushed(_, Ok(_)))));
            let _ = app.update(generic);
            let generic_id = app.models.selected_endpoint.clone().unwrap();
            assert_eq!(active.config("active").unwrap().kind, ProviderKind::Auto);
            assert_eq!(active.config("active").unwrap().endpoint_protocol, Some(EndpointProtocol::Messages));
            let instance = connection.request("runtime.describe", serde_json::json!({})).await.unwrap()["instance_id"].clone();
            let sid = connection.request("session.create", serde_json::json!({"source":"gui"})).await.unwrap()["session_id"]
                .as_str().unwrap().to_owned();
            app.chat.set_session_id_for_test(Some(sid.clone()));
            app.current = Some(app.library.as_ref().unwrap().session(&sid).unwrap());

            managed_draft(&mut app);
            let desired = app.config.clone();
            let revision = app.chat.settings_revision_for_test();
            let committed = app.models.committed_provider_revision;
            let preferences = std::fs::read(Preferences::path().unwrap()).unwrap();
            let saved_count = store.list().unwrap().len();
            let work = app.update(Message::Models(Action::SaveEndpoint));
            assert_eq!(app.chat.settings_revision_for_test(), revision);
            let acknowledged = provider_reply(work).await;
            assert!(matches!(&acknowledged, Message::Models(Action::ProviderPushed(_, Ok(_)))),
                "generic ACTIVE must not reboot the old provider or hit generic managed validation");
            assert!(active.config("active").unwrap() == desired, "native ACK follows persisted typed authority");
            assert_eq!(store.list().unwrap().len(), saved_count);
            assert_eq!(std::fs::read(Preferences::path().unwrap()).unwrap(), preferences);
            assert_eq!(app.models.committed_provider_revision, committed);
            assert_eq!(app.chat.settings_revision_for_test(), revision);
            let synchronize = app.update(acknowledged);
            assert_eq!(app.chat.settings_revision_for_test(), revision.wrapping_add(1));
            let synchronized = session_reply(synchronize).await;
            assert!(matches!(&synchronized, Message::Gateway(_, remote::Update::Configured(_, Ok(_)))));
            let _ = app.update(synchronized);
            assert_eq!(app.models.committed_provider_revision, committed.wrapping_add(1));
            let managed_id = app.models.selected_endpoint.clone().unwrap();
            assert!(store.config(&managed_id).unwrap() == desired);
            assert_eq!(connection.request("runtime.describe", serde_json::json!({})).await.unwrap()["instance_id"], instance);

            // Leave the selected chat before exercising saved-row selection.
            app.chat.set_session_id_for_test(None);
            app.current = None;
            let generic = provider_reply(app.update(Message::Models(Action::UseEndpoint(generic_id)))).await;
            assert!(matches!(&generic, Message::Models(Action::ProviderPushed(_, Ok(_)))));
            let _ = app.update(generic);
            assert_eq!(active.config("active").unwrap().kind, ProviderKind::Auto);
            let selected = provider_reply(app.update(Message::Models(Action::UseEndpoint(managed_id.clone())))).await;
            assert!(matches!(&selected, Message::Models(Action::ProviderPushed(_, Ok(_)))));
            let _ = app.update(selected);
            assert!(active.config("active").unwrap() == desired);

            // The native write can land before Cancel; its abandoned UI ACK
            // still cannot commit a saved endpoint, preferences or settings task.
            let baseline = app.config.clone();
            managed_draft(&mut app);
            app.config.model = "abandoned-managed-model".into();
            let committed = app.models.committed_provider_revision;
            let revision = app.chat.settings_revision_for_test();
            let preferences = std::fs::read(Preferences::path().unwrap()).unwrap();
            let saved_count = store.list().unwrap().len();
            let late = provider_reply(app.update(Message::Models(Action::SaveEndpoint))).await;
            assert!(matches!(&late, Message::Models(Action::ProviderPushed(_, Ok(_)))));
            let _ = app.update(Message::Models(Action::CancelEndpoint));
            assert_eq!(app.update(late).units(), 0);
            assert!(app.config == baseline);
            assert!(store.config(&managed_id).unwrap() == baseline);
            assert_eq!(store.list().unwrap().len(), saved_count);
            assert_eq!(std::fs::read(Preferences::path().unwrap()).unwrap(), preferences);
            assert_eq!(app.models.committed_provider_revision, committed);
            assert_eq!(app.chat.settings_revision_for_test(), revision);

            // Retiring a not-yet-polled typed Save must refuse before its RPC.
            managed_draft(&mut app);
            let before = std::fs::read(root.join("providers/endpoints.json")).unwrap();
            let work = app.update(Message::Models(Action::SaveEndpoint));
            let _ = app.update(Message::Models(Action::CancelEndpoint));
            let retired = provider_reply(work).await;
            assert!(matches!(&retired, Message::Models(Action::ProviderPushed(_, Err(_)))));
            assert_eq!(app.update(retired).units(), 0);
            assert_eq!(std::fs::read(root.join("providers/endpoints.json")).unwrap(), before);
            connection.close();
            host.shutdown().await.unwrap();
        });
    });
}
