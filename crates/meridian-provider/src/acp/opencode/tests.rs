use super::{IDLE_PROBES, PROBE_GAP, Wake};
use tokio::time::Instant;

fn waits_a_gap(wake: &Wake, since: Instant) -> bool {
    wake.due().is_some_and(|due| due >= since + PROBE_GAP)
}

#[test]
fn the_agent_is_asked_a_gap_after_a_sub_agent_ends() {
    let mut wake = Wake::default();
    assert!(!wake.pending());
    let ended = Instant::now();
    wake.arm();
    assert!(waits_a_gap(&wake, ended));
}

#[test]
fn an_agent_that_stays_idle_is_asked_a_set_number_of_times() {
    let mut wake = Wake::default();
    wake.arm();
    for _ in 1..IDLE_PROBES {
        let asked = Instant::now();
        wake.answered(false);
        assert!(waits_a_gap(&wake, asked));
    }
    wake.answered(false);
    assert!(!wake.pending());
}

#[test]
fn a_busy_answer_or_any_word_starts_the_count_over() {
    let restarts: [fn(&mut Wake); 2] = [|wake| wake.answered(true), Wake::heard];
    for restart in restarts {
        let mut wake = Wake::default();
        wake.arm();
        for _ in 1..IDLE_PROBES {
            wake.answered(false);
        }
        let restarted = Instant::now();
        restart(&mut wake);
        assert!(waits_a_gap(&wake, restarted));
        wake.answered(false);
        assert!(wake.pending());
    }
}

#[test]
fn words_with_no_report_to_wait_for_ask_nothing() {
    let mut wake = Wake::default();
    wake.heard();
    assert!(!wake.pending());
}
