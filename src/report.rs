//! Indexing events, independent of how they are rendered.

use std::time::Duration;

use crate::managers::ManagerMetadata;

/// Receives indexing events without knowing how they are displayed.
pub(crate) trait Reporter: Sync {
    fn info(&self, message: &str);
    fn stage(&self, message: &str, total: usize) -> Option<Box<dyn Stage + '_>>;
    fn manager_started(&self, manager: &ManagerMetadata);
    fn manager_finished(&self, manager: &ManagerMetadata, records: usize, elapsed: Duration);
}

/// One unit of work inside a stage.
pub(crate) trait Stage: Sync {
    fn advance(&self);
}

#[cfg(test)]
impl Reporter for () {
    fn info(&self, _message: &str) {}

    fn stage(&self, _message: &str, _total: usize) -> Option<Box<dyn Stage + '_>> {
        None
    }

    fn manager_started(&self, _manager: &ManagerMetadata) {}

    fn manager_finished(&self, _manager: &ManagerMetadata, _records: usize, _elapsed: Duration) {}
}
