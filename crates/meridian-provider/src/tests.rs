use super::ProviderError;
use super::driver::ProviderDriver;
use super::registry::ProviderRegistry;
use super::replay::ReplayProvider;
use meridian_core::ids::RunId;
use std::sync::Arc;
fn driver(id: &str) -> Arc<dyn ProviderDriver> {
    Arc::new(ReplayProvider::with_instance_id(id))
}

#[test]
fn a_turn_keeps_its_driver_after_the_agent_is_removed() {
    let mut registry = ProviderRegistry::default();
    let goose = driver("goose");
    registry.register(Arc::clone(&goose));
    let run_id = RunId::new();
    let lease = registry.bind_turn(run_id.clone(), Arc::clone(&goose));
    assert!(registry.unregister("goose"));

    let found = registry.driver_for_turn(&run_id, "goose").unwrap();
    assert!(Arc::ptr_eq(&found, &goose));
    assert!(matches!(
        registry.get("goose"),
        Err(ProviderError::NotRegistered(_))
    ));
    assert_eq!(registry.leased_drivers("goose").len(), 1);

    drop(lease);
    assert!(matches!(
        registry.driver_for_turn(&run_id, "goose"),
        Err(ProviderError::NotRegistered(_))
    ));
    assert!(registry.leased_drivers("goose").is_empty());
}

#[test]
fn releasing_one_holder_leaves_the_other_bound() {
    let registry = ProviderRegistry::default();
    let goose = driver("goose");
    let run_id = RunId::new();
    let first = registry.bind_turn(run_id.clone(), Arc::clone(&goose));
    let second = registry.bind_turn(run_id.clone(), Arc::clone(&goose));
    drop(first);
    assert!(Arc::ptr_eq(
        &registry.driver_for_turn(&run_id, "goose").unwrap(),
        &goose
    ));
    drop(second);
    assert!(registry.driver_for_turn(&run_id, "goose").is_err());
}

#[test]
fn a_second_driver_cannot_steal_a_live_turn() {
    let mut registry = ProviderRegistry::default();
    let original = driver("goose");
    let replacement = driver("goose");
    registry.register(Arc::clone(&original));
    let run_id = RunId::new();
    let live = registry.bind_turn(run_id.clone(), Arc::clone(&original));
    registry.register(Arc::clone(&replacement));
    let ignored = registry.bind_turn(run_id.clone(), Arc::clone(&replacement));

    assert!(registry.is_current("goose", &replacement));
    assert!(!registry.is_current("goose", &original));
    assert!(Arc::ptr_eq(
        &registry.driver_for_turn(&run_id, "goose").unwrap(),
        &original
    ));
    drop(ignored);
    assert!(Arc::ptr_eq(
        &registry.driver_for_turn(&run_id, "goose").unwrap(),
        &original
    ));
    let leased = registry.leased_drivers("goose");
    assert_eq!(leased.len(), 1);
    assert!(Arc::ptr_eq(&leased[0], &original));
    drop(live);
    assert!(Arc::ptr_eq(
        &registry.driver_for_turn(&run_id, "goose").unwrap(),
        &replacement
    ));
    assert!(registry.leased_drivers("goose").is_empty());
}
