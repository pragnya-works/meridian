use super::protocol::ClientCommand;
use meridian_server::custom_models::{ApiKey, CustomModelEdit, CustomModelInput};

#[test]
fn only_commands_carrying_a_typed_key_need_a_private_connection() {
    let edit = |api_key| CustomModelEdit {
        api_key,
        ..CustomModelEdit::default()
    };
    for (command, sends) in [
        (
            ClientCommand::UpdateCustomModel(edit(ApiKey::Entered("k".into()))),
            true,
        ),
        (
            ClientCommand::TestCustomModel(edit(ApiKey::Entered("k".into()))),
            true,
        ),
        (
            ClientCommand::UpdateCustomModel(edit(ApiKey::Entered(String::new()))),
            false,
        ),
        (ClientCommand::UpdateCustomModel(edit(ApiKey::Saved)), false),
        (ClientCommand::TestCustomModel(edit(ApiKey::Keyless)), false),
        (
            ClientCommand::AddCustomModel(CustomModelInput {
                api_key: "k".into(),
                ..CustomModelInput::default()
            }),
            true,
        ),
        (
            ClientCommand::AddCustomModel(CustomModelInput::default()),
            false,
        ),
        (ClientCommand::ListCustomModels, false),
    ] {
        assert_eq!(command.sends_api_key(), sends, "{command:?}");
    }
}
