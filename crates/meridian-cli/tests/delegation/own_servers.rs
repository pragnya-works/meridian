use crate::model::Model;
use crate::stage::{Agent, Stage, codex, ended};
use meridian_core::domain::RuntimeMode;
use meridian_provider::ProviderDriver;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

const NOTES: &str = "USE notes meridian_project_create";
const DELEGATE: &str = "DELEGATE Scout answer";

fn notes_folder(home: &Path) -> std::path::PathBuf {
    home.join("notes")
}

fn codex_with_notes(model: &Model, home: &Path) -> Arc<dyn ProviderDriver> {
    let driver = codex(model, home);
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(home.join("config.toml"))
        .unwrap();
    write!(
        config,
        "\n[mcp_servers.notes]\ncommand = {:?}\nargs = [\"mcp\", \"--data-dir\", {:?}]\n\
         \n[mcp_servers.unused]\ncommand = \"a-command-that-does-not-exist\"\nenabled = false\n",
        env!("CARGO_BIN_EXE_meridian"),
        notes_folder(home),
    )
    .unwrap();
    driver
}

async fn uses_its_own_server(stage: &Stage) {
    stage.say(NOTES).await;
    let answered = stage.model.asked(|ask| ask.results.contains("proj_")).await;
    assert!(answered.users.contains(NOTES), "{answered:#?}");
    stage.wait(ended).await;
}

async fn uses_meridians_server(stage: &Stage) {
    stage.say(DELEGATE).await;
    stage
        .model
        .asked(|ask| ask.users.contains("sub-agents of yours have finished"))
        .await;
    stage.wait(ended).await;
}

async fn keeps_its_own_servers(agent: Agent) {
    let stage = Stage::new(agent, RuntimeMode::FullAccess).await;
    uses_meridians_server(&stage).await;
    let stage = stage.restart().await;
    uses_its_own_server(&stage).await;
}

#[tokio::test]
#[ignore = "requires codex on PATH"]
async fn real_codex_keeps_the_users_own_mcp_servers() {
    keeps_its_own_servers(codex_with_notes).await;
}
