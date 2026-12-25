#[path = "support/app.rs"]
mod app;
#[path = "support/delegating.rs"]
mod delegating;
#[path = "delegation/flows.rs"]
mod flows;
#[path = "delegation/limits.rs"]
mod limits;
#[path = "delegation/line.rs"]
mod line;
#[path = "delegation/messages.rs"]
mod messages;
#[path = "delegation/stops.rs"]
mod stops;
#[path = "delegation/tokens.rs"]
mod tokens;
#[path = "support/tool_agent.rs"]
mod tool_agent;

use std::io::Write;

type Test = (&'static str, fn());

fn main() {
    if std::env::var_os(meridian_server::TOKEN_VAR).is_some() {
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let relay = meridian_server::relay(tokio::io::stdin(), tokio::io::stdout());
        tokio.block_on(relay).unwrap();
        std::process::exit(0);
    }
    if std::env::var_os(delegating::AGENT_VAR).is_some() {
        tool_agent::main();
        return;
    }
    let tests = [
        flows::TESTS,
        limits::TESTS,
        messages::TESTS,
        stops::TESTS,
        tokens::TESTS,
    ]
    .concat();
    run(&tests);
}

fn run(tests: &[Test]) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    if has("--list") {
        if !has("--ignored") {
            for (name, _) in tests {
                writeln!(std::io::stdout(), "{name}: test").ok();
            }
        }
        return;
    }
    let wanted: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let selected = tests.iter().filter(|(name, _)| {
        wanted.is_empty()
            || wanted.iter().any(|wanted| {
                if has("--exact") {
                    name == wanted
                } else {
                    name.contains(wanted.as_str())
                }
            })
    });
    for (name, test) in selected {
        test();
        writeln!(std::io::stdout(), "test {name} ... ok").ok();
    }
}

pub fn scenario(work: impl std::future::Future<Output = ()>) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    tokio.block_on(work);
    tokio.shutdown_timeout(std::time::Duration::from_secs(5));
}
