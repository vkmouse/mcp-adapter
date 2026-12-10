//! 後端名稱 → 後端。不聚合：每個後端各自獨立。

use crate::infra::config::ServerSpec;
use crate::service::backend::Backend;
use std::collections::BTreeMap;

pub struct Registry {
    backends: BTreeMap<String, Backend>,
}

impl Registry {
    pub fn new(servers: Vec<(String, ServerSpec)>) -> Self {
        let backends = servers.into_iter().map(|(name, spec)| {
            let b = Backend::from_spec(&name, spec);
            (name, b)
        }).collect();
        Self { backends }
    }

    pub fn get(&self, name: &str) -> Option<&Backend> {
        self.backends.get(name)
    }

    pub fn names(&self) -> Vec<&str> {
        self.backends.keys().map(String::as_str).collect()
    }

    pub async fn shutdown(&self) {
        for b in self.backends.values() {
            b.shutdown().await;
        }
    }
}
