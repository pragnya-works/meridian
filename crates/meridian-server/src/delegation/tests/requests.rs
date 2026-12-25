use super::*;
use meridian_core::domain::Attachment;
use meridian_provider::ProviderAttachment;
use std::path::PathBuf;

#[tokio::test]
async fn a_sub_agent_gets_the_threads_files_and_only_its_own_kind_gets_the_model() {
    let mut stage = Stage::new().await;
    let mut asked = request();
    asked.conversation.files = vec![PathBuf::from("earlier.png")];
    asked.attachments = vec![ProviderAttachment {
        metadata: Attachment {
            name: "now.png".to_owned(),
            media_type: "image/png".to_owned(),
            size: 1,
            sha256: String::new(),
        },
        path: PathBuf::from("now.png"),
    }];
    let thread_id = asked.thread.id.clone();
    let (running, _agent) = stage.begin_with(asked).await;
    for (agent, model) in [("played", Some("smart")), ("other", None)] {
        let task = json!({"task": "look", "agent": agent});
        stage.call(&running.holder, task).await.unwrap();
        let given = stage.prompted().await.request;
        assert_ne!(given.thread.id, thread_id);
        assert_eq!(given.run.thread_id, given.thread.id);
        let selection = &given.thread.model_selection;
        assert_eq!(selection.provider_instance_id, agent);
        assert_eq!(selection.model.as_deref(), model);
        assert_eq!(
            given.conversation.files,
            [PathBuf::from("earlier.png"), PathBuf::from("now.png")]
        );
        assert!(given.attachments.is_empty());
    }
}
