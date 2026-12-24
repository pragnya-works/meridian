use super::permissions::PermissionBroker;
use meridian_core::domain::PermissionDecision;
#[test]
fn broker_keeps_a_decision_that_arrives_before_the_waiter() {
    let broker = PermissionBroker::default();
    broker.resolve("req_early", PermissionDecision::Decline);
    let mut rx = broker.register("req_early");
    assert_eq!(rx.try_recv().unwrap(), PermissionDecision::Decline);
    assert_eq!(broker.pending_count(), 0);
}

#[test]
fn abandoned_waiters_are_removed() {
    let broker = PermissionBroker::default();
    let rx = broker.register("req_gone");
    drop(rx);
    broker.abandon("req_gone");
    assert_eq!(broker.pending_count(), 0);
}
