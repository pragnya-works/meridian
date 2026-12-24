use super::ProviderError;
use super::driver::{ProviderChanges, ProviderDescriptor, ProviderDriver};
use meridian_core::ids::RunId;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct ProviderRegistry {
    drivers: Arc<std::sync::RwLock<BTreeMap<String, Arc<dyn ProviderDriver>>>>,
    pub(super) changes: broadcast::Sender<String>,
    turns: Arc<std::sync::RwLock<HashMap<RunId, TurnBinding>>>,
}

struct TurnBinding {
    pub(super) driver: Arc<dyn ProviderDriver>,
    holders: usize,
}

#[must_use = "dropping the lease releases the driver before the turn finishes"]
pub struct TurnLease {
    pub(super) registry: ProviderRegistry,
    pub(super) run_id: RunId,
    release: bool,
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        if self.release {
            self.registry.release_turn(&self.run_id);
        }
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self {
            drivers: Arc::default(),
            changes: broadcast::channel(64).0,
            turns: Arc::default(),
        }
    }
}

impl ProviderRegistry {
    pub fn register(&mut self, driver: Arc<dyn ProviderDriver>) {
        driver.watch_changes(ProviderChanges {
            instance_id: driver.instance_id().to_owned(),
            sender: self.changes.clone(),
        });
        self.drivers
            .write()
            .expect("provider registry poisoned")
            .insert(driver.instance_id().to_owned(), driver);
    }

    pub fn subscribe_changes(&self) -> broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    pub fn get(&self, instance_id: &str) -> Result<Arc<dyn ProviderDriver>, ProviderError> {
        self.drivers
            .read()
            .expect("provider registry poisoned")
            .get(instance_id)
            .cloned()
            .ok_or_else(|| ProviderError::NotRegistered(instance_id.to_owned()))
    }

    pub fn unregister(&mut self, instance_id: &str) -> bool {
        self.drivers
            .write()
            .expect("provider registry poisoned")
            .remove(instance_id)
            .is_some()
    }

    pub fn bind_turn(&self, run_id: RunId, driver: Arc<dyn ProviderDriver>) -> TurnLease {
        let mut turns = self.turns.write().expect("provider registry poisoned");
        match turns.get_mut(&run_id) {
            Some(binding) if Arc::ptr_eq(&binding.driver, &driver) => {
                binding.holders = binding.holders.saturating_add(1);
                TurnLease {
                    registry: self.clone(),
                    run_id,
                    release: true,
                }
            }
            Some(_) => TurnLease {
                registry: self.clone(),
                run_id,
                release: false,
            },
            None => {
                turns.insert(run_id.clone(), TurnBinding { driver, holders: 1 });
                TurnLease {
                    registry: self.clone(),
                    run_id,
                    release: true,
                }
            }
        }
    }

    fn release_turn(&self, run_id: &RunId) {
        let mut turns = match self.turns.write() {
            Ok(turns) => turns,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(binding) = turns.get_mut(run_id) else {
            return;
        };
        binding.holders = binding.holders.saturating_sub(1);
        if binding.holders == 0 {
            turns.remove(run_id);
        }
    }

    pub fn driver_running(&self, run_id: &RunId) -> Option<Arc<dyn ProviderDriver>> {
        let turns = self.turns.read().expect("provider registry poisoned");
        turns.get(run_id).map(|turn| Arc::clone(&turn.driver))
    }

    pub fn driver_for_turn(
        &self,
        run_id: &RunId,
        instance_id: &str,
    ) -> Result<Arc<dyn ProviderDriver>, ProviderError> {
        match self.driver_running(run_id) {
            Some(driver) => Ok(driver),
            None => self.get(instance_id),
        }
    }

    pub fn is_current(&self, instance_id: &str, driver: &Arc<dyn ProviderDriver>) -> bool {
        self.drivers
            .read()
            .expect("provider registry poisoned")
            .get(instance_id)
            .is_some_and(|current| Arc::ptr_eq(current, driver))
    }

    pub fn leased_drivers(&self, instance_id: &str) -> Vec<Arc<dyn ProviderDriver>> {
        let turns = self.turns.read().expect("provider registry poisoned");
        let mut drivers = Vec::new();
        for binding in turns.values() {
            if binding.driver.instance_id() == instance_id
                && !drivers
                    .iter()
                    .any(|driver| Arc::ptr_eq(driver, &binding.driver))
            {
                drivers.push(Arc::clone(&binding.driver));
            }
        }
        drivers
    }

    pub fn instance_ids(&self) -> Vec<String> {
        self.drivers
            .read()
            .expect("provider registry poisoned")
            .keys()
            .cloned()
            .collect()
    }

    pub fn descriptors(&self) -> Vec<ProviderDescriptor> {
        self.drivers
            .read()
            .expect("provider registry poisoned")
            .values()
            .map(|driver| driver.descriptor())
            .collect()
    }
}
