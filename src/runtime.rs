use std::time::Duration;

use anyhow::{Context, Result};
use bollard::{API_DEFAULT_VERSION, Docker};

use crate::config::DockerConfig;

/// 通过 Docker-compatible API 访问 Docker 或 Podman。
#[derive(Clone)]
pub struct ContainerRuntime {
    socket: String,
    timeout_seconds: u64,
    timeout: Duration,
}

impl ContainerRuntime {
    pub fn new(config: &DockerConfig) -> Self {
        Self {
            socket: config.socket.clone(),
            timeout_seconds: config.timeout_seconds,
            timeout: Duration::from_secs(config.timeout_seconds),
        }
    }

    pub fn client(&self) -> Result<Docker> {
        Docker::connect_with_unix(&self.socket, self.timeout_seconds, API_DEFAULT_VERSION)
            .context("创建容器运行时 Socket 客户端失败")
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}
