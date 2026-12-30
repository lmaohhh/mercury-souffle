//! Save completion is a transaction, not the gesture that starts its future.
use super::*;
use iced::futures::StreamExt;

pub(super) fn commit_save(app: &mut Mercury) {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
        let host = local_owner(app).await;
        let before = app.models.committed_provider_revision;
        let message = provider_reply(app.update(Message::Models(Action::SaveEndpoint))).await;
        assert!(matches!(&message, Message::Models(Action::ProviderPushed(_,Ok(_)))));
        let _ = app.update(message);
        assert!(app.models.committed_provider_revision != before, "a no-op test must still reach its commit boundary");
        app.chat.connection.as_ref().unwrap().close();
        host.shutdown().await.unwrap();
    });
}

#[test]
fn endpoint_protocol_local_managed_proxy_save_and_selection_use_its_typed_owner() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
            let (mut app, _directory, store) = app_with_store();
            app.config.kind = ProviderKind::CliProxyApi;
            app.config.cliproxyapi = Some(std::sync::Arc::new(mercury_engine::cliproxyapi::CliproxyApiOptions::default()));
            app.config.validate().unwrap();
            let original = app.config.cliproxyapi.clone();
            let host = local_owner(&mut app).await;
            let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
            let message = provider_reply(app.update(Message::Models(Action::SaveEndpoint))).await;
            assert!(matches!(&message, Message::Models(Action::ProviderPushed(_,Ok(_)))), "managed save must not hit generic provider.set rejection");
            let _ = app.update(message);
            let id = app.models.selected_endpoint.clone().unwrap();
            assert_eq!(store.config(&id).unwrap().kind, ProviderKind::CliProxyApi);
            assert!(store.config(&id).unwrap().cliproxyapi == original);
            let selected = provider_reply(app.update(Message::Models(Action::UseEndpoint(id)))).await;
            assert!(matches!(&selected, Message::Models(Action::ProviderPushed(_,Ok(_)))), "saved-row selection keeps the same specialized control");
            let _ = app.update(selected);
            assert!(app.config.cliproxyapi == original);
            app.chat.connection.as_ref().unwrap().close();
            host.shutdown().await.unwrap();
        });
    });
}

async fn provider_reply(task: Task<Message>) -> Message {
    let mut stream = iced_runtime::task::into_stream(task).expect("Save starts real asynchronous work");
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(action) = stream.next().await {
            if let iced_runtime::Action::Output(message) = action
                && matches!(&message, Message::Models(Action::ProviderPushed(..)))
            { return message; }
        }
        panic!("Save never returned a provider result");
    }).await.unwrap()
}
async fn local_owner(app: &mut Mercury) -> mercury_gateway::GatewayHost {
    let root = app.library.as_ref().unwrap().root().to_owned();
    let host = mercury_gateway::GatewayHost::bind(([127,0,0,1],0).into()).await.unwrap();
    host.start_profile(mercury_gateway::GatewayConfig::new(root.clone(), app.config.clone())).await.unwrap();
    app.chat.connection = Some(remote::Connection::new(root, remote::Route::Local, app.config.clone()));
    host
}
fn app_with_store() -> (Mercury, tempfile::TempDir, EndpointStore) {
    let (mut app, boot) = Mercury::new();
    drop(boot);
    let directory = tempfile::tempdir().unwrap();
    let store = EndpointStore::open(directory.path()).unwrap();
    app.models.vault = Some(store.clone());
    app.config = Config { base_url:"http://127.0.0.1:1/v1".into(),model:"fixture".into(),..Default::default() };
    (app, directory, store)
}

#[test]
fn endpoint_protocol_real_save_task_waits_for_owned_ack_and_cancel_retires_it() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
            let (mut app, _directory, store) = app_with_store();
            let host = local_owner(&mut app).await;
            let active = app.config.clone();
            let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
            let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Responses))));
            let revision = app.chat.settings_revision_for_test();
            let preferences = std::fs::read(Preferences::path().unwrap()).ok();
            let work = app.update(Message::Models(Action::SaveEndpoint));
            assert_eq!(app.chat.settings_revision_for_test(), revision, "Save gesture must not start configure_session");
            assert!(store.list().unwrap().is_empty());
            // Run the real native RPC, but deliberately delay delivery of its acknowledgement.
            let acknowledged = provider_reply(work).await;
            assert!(matches!(&acknowledged, Message::Models(Action::ProviderPushed(_,Ok(_)))));
            assert_eq!(std::fs::read(Preferences::path().unwrap()).ok(), preferences);
            let _ = app.update(Message::Models(Action::CancelEndpoint));
            let stale = app.update(acknowledged);
            assert_eq!(stale.units(), 0, "an abandoned ACK schedules no captured settings task");
            assert!(app.config == active);
            assert!(store.list().unwrap().is_empty());
            assert_eq!(app.chat.settings_revision_for_test(), revision);
            let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
            let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Responses))));
            let reply = provider_reply(app.update(Message::Models(Action::SaveEndpoint))).await;
            assert!(app.models.selected_endpoint.is_none());
            let _ = app.update(reply);
            let id = app.models.selected_endpoint.as_ref().expect("matching successful ACK commits the record");
            assert_eq!(store.config(id).unwrap().endpoint_protocol, Some(EndpointProtocol::Responses));
            let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Messages))));
            let _ = app.update(Message::Models(Action::CancelEndpoint));
            assert_eq!(app.config.endpoint_protocol, Some(EndpointProtocol::Responses));
            app.chat.connection.as_ref().unwrap().close();
            host.shutdown().await.unwrap();
        });
    });
}

#[test]
fn endpoint_protocol_apply_errors_belong_to_the_failed_route_not_the_next_catalog() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _directory, _) = app_with_store();
        let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
        let request = app.begin_provider_push();
        let _ = app.update(Message::Models(Action::ProviderPushed(request,Err("A failed to apply".into()))));
        let matching = app.catalog_request();
        let base = app.config.base_url.clone();
        let _ = app.update(Message::Models(Action::Loaded(matching,Ok((base,Vec::new())))));
        assert_eq!(app.models.error.as_deref(), Some("A failed to apply"));
        let _ = app.update(Message::Models(Action::CancelEndpoint));
        let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
        app.config.base_url = "http://127.0.0.1:2/v1".into();
        app.models.invalidate();
        let next = app.catalog_request();
        let base = app.config.base_url.clone();
        let _ = app.update(Message::Models(Action::Loaded(next,Ok((base,Vec::new())))));
        assert!(app.models.error.is_none(), "B's owned catalog cannot resurrect A's failed save");
    });
}

#[path = "save_task_tests.rs"]
mod task_tests;
#[path = "managed_save_tests.rs"]
mod managed_tests;
