use std::sync::{Arc, RwLock};

use flowbench_core::{FlowBenchPaths, ServerConfig};
use flowbench_orchestrator::Orchestrator;
use flowbench_store::Store;
use tokio::sync::watch;

#[derive(Clone)]
pub struct AppState {
    pub orchestrator: Orchestrator,
    pub store: Store,
    pub paths: FlowBenchPaths,
    pub server_config: Arc<RwLock<ServerConfig>>,
    pub rebind_tx: watch::Sender<ServerConfig>,
}

impl AppState {
    pub fn new(
        orchestrator: Orchestrator,
        store: Store,
        paths: FlowBenchPaths,
        initial_server: ServerConfig,
    ) -> (Self, watch::Receiver<ServerConfig>) {
        let (rebind_tx, rebind_rx) = watch::channel(initial_server.clone());
        let state = Self {
            orchestrator,
            store,
            paths,
            server_config: Arc::new(RwLock::new(initial_server)),
            rebind_tx,
        };
        (state, rebind_rx)
    }

    pub fn current_server_config(&self) -> ServerConfig {
        self.server_config.read().expect("server_cfg lock").clone()
    }
}
