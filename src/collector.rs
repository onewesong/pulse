use std::{
    collections::HashMap,
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use bollard::{
    Docker,
    models::{ContainerStatsResponse, ContainerSummary, EventMessageTypeEnum},
    query_parameters::{EventsOptionsBuilder, ListContainersOptionsBuilder, StatsOptionsBuilder},
};
use futures_util::{StreamExt, TryStreamExt, stream};
use tokio::{
    sync::Semaphore,
    time::{MissedTickBehavior, timeout},
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::{
    alerts::Tick,
    config::{AppConfig, FilterConfig, labels_match},
    db::Database,
    models::{ContainerMetadata, MetricSample, NewContainerEvent, Observation, SystemMetricSample},
    runtime::ContainerRuntime,
};

pub async fn run_sampler(
    db: Database,
    config: Arc<AppConfig>,
    runtime: ContainerRuntime,
    cancel: CancellationToken,
) {
    let mut ticker = tokio::time::interval(Duration::from_secs(config.collector.interval_seconds));
    let mut cpu_counters = HashMap::new();
    let mut tick_number = 0;
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            _ = ticker.tick() => {
                if !config.collector.enabled {
                    continue;
                }
                tick_number += 1;
                let tick = Tick { number: tick_number, at: Instant::now() };
                match collect_once(&db, &config, &runtime, &mut cpu_counters).await {
                    Ok(observations) => {
                        if let Some(alerts) = &db.alert_input {
                            alerts.containers(tick, observations);
                        }
                    }
                    Err(error) => {
                        error!(%error, "容器指标采集失败");
                        let _ = db.set_collector_status(false, Some(&format!("{error:#}"))).await;
                    }
                }
            }
        }
    }
    debug!("指标采集任务已停止");
}

#[derive(Clone, Copy)]
struct CpuCounters {
    total_usage: u64,
    system_usage: u64,
}

struct CollectedObservation {
    container: ContainerMetadata,
    stats: Option<ContainerStatsResponse>,
}

pub async fn run_event_listener(
    db: Database,
    config: Arc<AppConfig>,
    runtime: ContainerRuntime,
    cancel: CancellationToken,
) {
    let mut backoff = Duration::from_secs(1);
    let mut since = chrono::Utc::now().timestamp().to_string();

    while !cancel.is_cancelled() {
        if !config.collector.enabled {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(1)) => continue,
            }
        }
        match runtime.client() {
            Ok(docker) => {
                let event_filters = HashMap::from([("type", vec!["container"])]);
                let options = EventsOptionsBuilder::default()
                    .since(&since)
                    .filters(&event_filters)
                    .build();
                let mut events = Box::pin(docker.events(Some(options)));
                backoff = Duration::from_secs(1);
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        event = events.try_next() => match event {
                            Ok(Some(event)) => {
                                if let Some(time) = event.time {
                                    // 重连时允许重复拉取同一秒，数据库唯一键会去重，避免漏掉同秒事件。
                                    since = time.to_string();
                                }
                                if let Some(event) = convert_event(event, &config.filters)
                                    && let Err(error) = db.write_event(&event).await
                                {
                                    warn!(%error, "保存容器事件失败");
                                }
                            }
                            Ok(None) => break,
                            Err(error) => {
                                warn!(%error, "容器事件流断开");
                                break;
                            }
                        }
                    }
                }
            }
            Err(error) => warn!(%error, "无法连接容器事件流"),
        }

        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

pub async fn run_cleanup(db: Database, retention_days: u64, cancel: CancellationToken) {
    let mut ticker = tokio::time::interval(Duration::from_secs(60 * 60));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = ticker.tick() => {
                let age_ms = (retention_days as i64).saturating_mul(86_400_000);
                let cutoff = chrono::Utc::now().timestamp_millis().saturating_sub(age_ms);
                match db.cleanup_before(cutoff).await {
                    Ok((metrics, events, containers, system_metrics)) => {
                        info!(metrics, events, containers, system_metrics, "历史数据清理完成");
                    }
                    Err(error) => warn!(%error, "历史数据清理失败"),
                }
            }
        }
    }
}

pub async fn run_system_sampler(
    db: Database,
    interval_seconds: u64,
    enabled: bool,
    cancel: CancellationToken,
) {
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_seconds));
    let mut previous_cpu = None;
    let mut tick_number = 0;
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = ticker.tick() => {
                if !enabled {
                    continue;
                }
                tick_number += 1;
                let tick = Tick { number: tick_number, at: Instant::now() };
                match read_system_metric(&mut previous_cpu) {
                    Ok(sample) => match db.write_system_metric(&sample).await {
                        Ok(()) => {
                            if let Some(alerts) = &db.alert_input {
                                alerts.system(tick, sample);
                            }
                        }
                        Err(error) => warn!(%error, "保存系统连接指标失败"),
                    },
                    Err(error) => warn!(%error, "读取系统连接指标失败"),
                }
            }
        }
    }
    debug!("系统指标采集任务已停止");
}

#[derive(Clone, Copy)]
struct HostCpuCounters {
    total: u64,
    idle: u64,
}

fn read_system_metric(previous_cpu: &mut Option<HostCpuCounters>) -> Result<SystemMetricSample> {
    let mut counts = TcpStateCounts::default();
    read_tcp_table("/proc/net/tcp", &mut counts).context("读取 /proc/net/tcp 失败")?;
    read_tcp_table("/proc/net/tcp6", &mut counts).context("读取 /proc/net/tcp6 失败")?;
    let current_cpu = read_proc_stat().context("读取 /proc/stat 失败")?;
    let cpu_percent = previous_cpu.and_then(|previous| {
        let total_delta = current_cpu.total.checked_sub(previous.total)?;
        let idle_delta = current_cpu.idle.checked_sub(previous.idle)?;
        (total_delta > 0 && idle_delta <= total_delta)
            .then_some((total_delta - idle_delta) as f64 / total_delta as f64 * 100.0)
    });
    *previous_cpu = Some(current_cpu);
    let (memory_used_bytes, memory_total_bytes, memory_percent) = read_meminfo()?;
    Ok(counts.into_sample(
        chrono::Utc::now().timestamp_millis(),
        cpu_percent,
        memory_used_bytes,
        memory_total_bytes,
        memory_percent,
    ))
}

fn read_proc_stat() -> Result<HostCpuCounters> {
    let content = fs::read_to_string("/proc/stat")?;
    let line = content
        .lines()
        .find(|line| line.starts_with("cpu "))
        .ok_or_else(|| anyhow!("/proc/stat 缺少 cpu 行"))?;
    let values: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()?;
    let total = values.iter().copied().sum();
    let idle = values.get(3).copied().unwrap_or(0) + values.get(4).copied().unwrap_or(0);
    Ok(HostCpuCounters { total, idle })
}

fn read_meminfo() -> Result<(Option<i64>, Option<i64>, Option<f64>)> {
    let content = fs::read_to_string("/proc/meminfo")?;
    let mut total_kib = None;
    let mut available_kib = None;
    for line in content.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let value = rest
            .split_whitespace()
            .next()
            .and_then(|value| value.parse::<i64>().ok());
        match key {
            "MemTotal" => total_kib = value,
            "MemAvailable" => available_kib = value,
            _ => {}
        }
    }
    let Some(total_kib) = total_kib else {
        return Ok((None, None, None));
    };
    let total = total_kib.saturating_mul(1024);
    let available = available_kib.unwrap_or(total_kib).clamp(0, total_kib);
    let used = total_kib.saturating_sub(available).saturating_mul(1024);
    let percent = if total_kib > 0 {
        Some(used as f64 / total as f64 * 100.0)
    } else {
        None
    };
    Ok((Some(used), Some(total), percent))
}

#[derive(Default)]
struct TcpStateCounts {
    total: i64,
    established: i64,
    listen: i64,
    time_wait: i64,
    syn_sent: i64,
    syn_recv: i64,
    fin_wait1: i64,
    fin_wait2: i64,
    close: i64,
    close_wait: i64,
    last_ack: i64,
    closing: i64,
}

impl TcpStateCounts {
    fn into_sample(
        self,
        sampled_at_ms: i64,
        cpu_percent: Option<f64>,
        memory_used_bytes: Option<i64>,
        memory_total_bytes: Option<i64>,
        memory_percent: Option<f64>,
    ) -> SystemMetricSample {
        SystemMetricSample {
            sampled_at_ms,
            cpu_percent,
            memory_used_bytes,
            memory_total_bytes,
            memory_percent,
            tcp_total: self.total,
            tcp_established: self.established,
            tcp_listen: self.listen,
            tcp_time_wait: self.time_wait,
            tcp_syn_sent: self.syn_sent,
            tcp_syn_recv: self.syn_recv,
            tcp_fin_wait1: self.fin_wait1,
            tcp_fin_wait2: self.fin_wait2,
            tcp_close: self.close,
            tcp_close_wait: self.close_wait,
            tcp_last_ack: self.last_ack,
            tcp_closing: self.closing,
        }
    }
}

fn read_tcp_table(path: &str, counts: &mut TcpStateCounts) -> Result<()> {
    let content = fs::read_to_string(path)?;
    for line in content.lines().skip(1) {
        let fields: Vec<_> = line.split_whitespace().collect();
        let Some(state) = fields.get(3) else { continue };
        let Ok(state) = u8::from_str_radix(state, 16) else {
            continue;
        };
        counts.total += 1;
        match state {
            0x01 => counts.established += 1,
            0x02 => counts.syn_sent += 1,
            0x03 => counts.syn_recv += 1,
            0x04 => counts.fin_wait1 += 1,
            0x05 => counts.fin_wait2 += 1,
            0x06 => counts.time_wait += 1,
            0x07 => counts.close += 1,
            0x08 => counts.close_wait += 1,
            0x09 => counts.last_ack += 1,
            0x0A => counts.listen += 1,
            0x0B => counts.closing += 1,
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod system_metric_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parses_tcp_states_and_ignores_invalid_rows() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        writeln!(file, "  sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode").unwrap();
        writeln!(file, "   0: 0100007F:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000   0        0 1 1 ffff").unwrap();
        writeln!(file, "   1: 0100007F:0017 00000000:0000 01 00000000:00000000 00:00000000 00000000   0        0 2 1 ffff").unwrap();
        writeln!(file, " malformed").unwrap();
        let mut counts = TcpStateCounts::default();
        read_tcp_table(file.path().to_str().unwrap(), &mut counts).unwrap();
        assert_eq!(counts.total, 2);
        assert_eq!(counts.listen, 1);
        assert_eq!(counts.established, 1);
    }
}

async fn collect_once(
    db: &Database,
    config: &AppConfig,
    runtime: &ContainerRuntime,
    cpu_counters: &mut HashMap<String, CpuCounters>,
) -> Result<Vec<Observation>> {
    let docker = runtime.client()?;
    docker.ping().await.context("容器运行时 ping 失败")?;
    let containers = docker
        .list_containers(Some(
            ListContainersOptionsBuilder::default().all(true).build(),
        ))
        .await
        .context("列出容器失败")?;
    let now = chrono::Utc::now().timestamp_millis();
    let selected: Vec<_> = containers
        .into_iter()
        .filter(|container| {
            labels_match(
                container.labels.as_ref().unwrap_or(&HashMap::new()),
                &config.filters,
            )
        })
        .collect();

    let semaphore = Arc::new(Semaphore::new(config.collector.concurrency));
    let observations = stream::iter(selected.into_iter().map(|container| {
        let docker = docker.clone();
        let semaphore = semaphore.clone();
        let timeout_duration = runtime.timeout();
        async move {
            let metadata = metadata_from_summary(&container, now)?;
            if metadata.state != "running" {
                return Ok::<_, anyhow::Error>(CollectedObservation {
                    container: metadata,
                    stats: None,
                });
            }
            let _permit = semaphore.acquire_owned().await?;
            let id = metadata.docker_id.clone();
            let stat = timeout(timeout_duration, read_stats(&docker, &id)).await;
            let stats = match stat {
                Ok(Ok(stats)) => Some(stats),
                Ok(Err(error)) => {
                    warn!(container_id = %id, %error, "读取容器指标失败");
                    None
                }
                Err(_) => {
                    warn!(container_id = %id, "读取容器指标超时");
                    None
                }
            };
            Ok(CollectedObservation {
                container: metadata,
                stats,
            })
        }
    }))
    .buffer_unordered(config.collector.concurrency)
    .filter_map(|result| async {
        match result {
            Ok(observation) => Some(observation),
            Err(error) => {
                warn!(%error, "忽略无效的容器记录");
                None
            }
        }
    })
    .collect::<Vec<_>>()
    .await;

    let observations = observations
        .into_iter()
        .map(|observation| Observation {
            sample: observation.stats.as_ref().map(|stats| {
                sample_from_stats_with_counters(
                    &observation.container.docker_id,
                    now,
                    stats,
                    cpu_counters,
                )
            }),
            container: observation.container,
        })
        .collect::<Vec<_>>();

    db.write_observations(&observations)
        .await
        .context("批量保存采集结果失败")?;
    db.set_collector_status(true, None).await?;
    debug!(containers = observations.len(), "容器指标采集完成");
    Ok(observations)
}

async fn read_stats(docker: &Docker, id: &str) -> Result<ContainerStatsResponse> {
    let mut stream = docker.stats(
        id,
        Some(
            StatsOptionsBuilder::default()
                .stream(false)
                .one_shot(false)
                .build(),
        ),
    );
    stream
        .try_next()
        .await?
        .ok_or_else(|| anyhow!("容器运行时未返回指标"))
}

fn metadata_from_summary(summary: &ContainerSummary, seen_at_ms: i64) -> Result<ContainerMetadata> {
    let docker_id = summary
        .id
        .clone()
        .ok_or_else(|| anyhow!("容器记录缺少 ID"))?;
    let name = summary
        .names
        .as_ref()
        .and_then(|names| names.first())
        .map(|name| name.trim_start_matches('/').to_string())
        .unwrap_or_else(|| docker_id.chars().take(12).collect());
    Ok(ContainerMetadata {
        docker_id,
        name,
        image: summary.image.clone().unwrap_or_default(),
        labels: summary.labels.clone().unwrap_or_default(),
        state: summary
            .state
            .map(|state| state.to_string())
            .unwrap_or_else(|| "unknown".into()),
        status: summary.status.clone().unwrap_or_default(),
        docker_created_at_ms: summary.created.map(|seconds| seconds.saturating_mul(1000)),
        seen_at_ms,
    })
}

pub(crate) fn sample_from_stats(
    id: &str,
    sampled_at_ms: i64,
    stats: &ContainerStatsResponse,
) -> MetricSample {
    let cpu_percent = cpu_percent(stats);
    let (memory_working_set_bytes, memory_limit_bytes, memory_percent) = memory_values(stats);
    let (network_rx_bytes, network_tx_bytes) = network_values(stats);
    let (block_read_bytes, block_write_bytes) = block_values(stats);
    let pids = stats
        .pids_stats
        .as_ref()
        .and_then(|pids| pids.current)
        .map(saturating_i64);

    MetricSample {
        container_id: id.to_string(),
        sampled_at_ms,
        cpu_percent,
        memory_working_set_bytes,
        memory_limit_bytes,
        memory_percent,
        network_rx_bytes,
        network_tx_bytes,
        block_read_bytes,
        block_write_bytes,
        pids,
    }
}

fn sample_from_stats_with_counters(
    id: &str,
    sampled_at_ms: i64,
    stats: &ContainerStatsResponse,
    cpu_counters: &mut HashMap<String, CpuCounters>,
) -> MetricSample {
    let mut sample = sample_from_stats(id, sampled_at_ms, stats);
    if sample.cpu_percent.is_none() {
        sample.cpu_percent = cpu_percent_from_previous(stats, cpu_counters.get(id).copied());
    }
    if let Some(counters) = cpu_counters_from_stats(stats) {
        cpu_counters.insert(id.to_string(), counters);
    }
    sample
}

fn cpu_percent(stats: &ContainerStatsResponse) -> Option<f64> {
    let current = stats.cpu_stats.as_ref()?;
    let previous = stats.precpu_stats.as_ref()?;
    let cpu_delta = current
        .cpu_usage
        .as_ref()?
        .total_usage?
        .checked_sub(previous.cpu_usage.as_ref()?.total_usage?)?;
    let system_delta = current
        .system_cpu_usage?
        .checked_sub(previous.system_cpu_usage?)?;
    if system_delta == 0 {
        return None;
    }
    let online_cpus = current
        .online_cpus
        .map(u64::from)
        .or_else(|| {
            current
                .cpu_usage
                .as_ref()?
                .percpu_usage
                .as_ref()
                .map(|cpus| cpus.len() as u64)
        })
        .unwrap_or(1);
    Some(cpu_delta as f64 / system_delta as f64 * online_cpus as f64 * 100.0)
}

fn cpu_percent_from_previous(
    stats: &ContainerStatsResponse,
    previous: Option<CpuCounters>,
) -> Option<f64> {
    let current = cpu_counters_from_stats(stats)?;
    let previous = previous?;
    let cpu_delta = current.total_usage.checked_sub(previous.total_usage)?;
    let system_delta = current.system_usage.checked_sub(previous.system_usage)?;
    if system_delta == 0 {
        return None;
    }
    // Podman omits `precpu_stats.system_cpu_usage`. Unlike Docker's formula,
    // its system counter is already normalized across online CPUs, so applying
    // the online CPU multiplier here would over-report by the host core count.
    Some(cpu_delta as f64 / system_delta as f64 * 100.0)
}

fn cpu_counters_from_stats(stats: &ContainerStatsResponse) -> Option<CpuCounters> {
    let cpu = stats.cpu_stats.as_ref()?;
    Some(CpuCounters {
        total_usage: cpu.cpu_usage.as_ref()?.total_usage?,
        system_usage: cpu.system_cpu_usage?,
    })
}

fn memory_values(stats: &ContainerStatsResponse) -> (Option<i64>, Option<i64>, Option<f64>) {
    let Some(memory) = stats.memory_stats.as_ref() else {
        return (None, None, None);
    };
    let usage = memory.usage;
    let cache = memory
        .stats
        .as_ref()
        .and_then(|values| {
            values
                .get("total_inactive_file")
                .or_else(|| values.get("inactive_file"))
                .copied()
        })
        .unwrap_or(0);
    let working_set = usage.map(|value| value.saturating_sub(cache));
    let limit = memory.limit.filter(|limit| *limit > 0);
    let percent = working_set
        .zip(limit)
        .map(|(used, limit)| used as f64 / limit as f64 * 100.0);
    (
        working_set.map(saturating_i64),
        limit.map(saturating_i64),
        percent,
    )
}

fn network_values(stats: &ContainerStatsResponse) -> (Option<i64>, Option<i64>) {
    let Some(networks) = stats.networks.as_ref() else {
        return (None, None);
    };
    let rx = networks
        .values()
        .filter_map(|network| network.rx_bytes)
        .fold(0_u64, u64::saturating_add);
    let tx = networks
        .values()
        .filter_map(|network| network.tx_bytes)
        .fold(0_u64, u64::saturating_add);
    (Some(saturating_i64(rx)), Some(saturating_i64(tx)))
}

fn block_values(stats: &ContainerStatsResponse) -> (Option<i64>, Option<i64>) {
    let Some(entries) = stats
        .blkio_stats
        .as_ref()
        .and_then(|stats| stats.io_service_bytes_recursive.as_ref())
    else {
        return (None, None);
    };
    let mut read = 0_u64;
    let mut write = 0_u64;
    for entry in entries {
        match entry.op.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("read") => read = read.saturating_add(entry.value.unwrap_or(0)),
            Some("write") => write = write.saturating_add(entry.value.unwrap_or(0)),
            _ => {}
        }
    }
    (Some(saturating_i64(read)), Some(saturating_i64(write)))
}

fn convert_event(
    event: bollard::models::EventMessage,
    filters: &FilterConfig,
) -> Option<NewContainerEvent> {
    if event.typ != Some(EventMessageTypeEnum::CONTAINER) {
        return None;
    }
    let actor = event.actor?;
    let id = actor.id?;
    let attributes = actor.attributes.unwrap_or_default();
    if !labels_match(&attributes, filters) {
        return None;
    }
    let action = event.action.unwrap_or_else(|| "unknown".into());
    if !matches!(
        action.as_str(),
        "create"
            | "start"
            | "stop"
            | "die"
            | "kill"
            | "destroy"
            | "restart"
            | "pause"
            | "unpause"
            | "oom"
    ) {
        return None;
    }
    let state = match action.as_str() {
        "start" | "restart" | "unpause" => "running",
        "pause" => "paused",
        "create" => "created",
        "stop" | "die" | "kill" | "destroy" => "exited",
        "oom" => "running",
        _ => unreachable!(),
    };
    let occurred_at_ms = event
        .time_nano
        .map(|nanos| nanos / 1_000_000)
        .or_else(|| event.time.map(|seconds| seconds.saturating_mul(1000)))
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    let exit_code = attributes
        .get("exitCode")
        .and_then(|value| value.parse().ok());
    Some(NewContainerEvent {
        container: ContainerMetadata {
            docker_id: id,
            name: attributes
                .get("name")
                .cloned()
                .unwrap_or_else(|| "unknown".into()),
            image: attributes.get("image").cloned().unwrap_or_default(),
            labels: attributes.clone(),
            state: state.into(),
            status: action.clone(),
            docker_created_at_ms: None,
            seen_at_ms: occurred_at_ms,
        },
        event_type: "container".into(),
        action: action.clone(),
        occurred_at_ms,
        exit_code,
        oom_killed: action == "oom",
        attributes,
    })
}

fn saturating_i64(value: u64) -> i64 {
    value.min(i64::MAX as u64) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use bollard::models::{
        ContainerCpuStats, ContainerCpuUsage, ContainerMemoryStats, ContainerNetworkStats,
    };

    #[test]
    fn calculates_cpu_memory_and_network() {
        let stats = ContainerStatsResponse {
            cpu_stats: Some(ContainerCpuStats {
                cpu_usage: Some(ContainerCpuUsage {
                    total_usage: Some(300),
                    ..Default::default()
                }),
                system_cpu_usage: Some(2_000),
                online_cpus: Some(2),
                ..Default::default()
            }),
            precpu_stats: Some(ContainerCpuStats {
                cpu_usage: Some(ContainerCpuUsage {
                    total_usage: Some(100),
                    ..Default::default()
                }),
                system_cpu_usage: Some(1_000),
                ..Default::default()
            }),
            memory_stats: Some(ContainerMemoryStats {
                usage: Some(1_000),
                limit: Some(2_000),
                stats: Some(HashMap::from([("inactive_file".into(), 200)])),
                ..Default::default()
            }),
            networks: Some(HashMap::from([(
                "eth0".into(),
                ContainerNetworkStats {
                    rx_bytes: Some(10),
                    tx_bytes: Some(20),
                    ..Default::default()
                },
            )])),
            ..Default::default()
        };
        let sample = sample_from_stats("id", 1, &stats);
        assert_eq!(sample.cpu_percent, Some(40.0));
        assert_eq!(sample.memory_working_set_bytes, Some(800));
        assert_eq!(sample.memory_percent, Some(40.0));
        assert_eq!(sample.network_rx_bytes, Some(10));
    }

    #[test]
    fn invalid_deltas_produce_no_cpu_spike() {
        let stats = ContainerStatsResponse {
            cpu_stats: Some(ContainerCpuStats {
                cpu_usage: Some(ContainerCpuUsage {
                    total_usage: Some(1),
                    ..Default::default()
                }),
                system_cpu_usage: Some(1),
                ..Default::default()
            }),
            precpu_stats: Some(ContainerCpuStats {
                cpu_usage: Some(ContainerCpuUsage {
                    total_usage: Some(2),
                    ..Default::default()
                }),
                system_cpu_usage: Some(2),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(sample_from_stats("id", 1, &stats).cpu_percent, None);
    }

    #[test]
    fn uses_previous_collection_when_podman_omits_precpu_system_usage() {
        let stats = ContainerStatsResponse {
            cpu_stats: Some(ContainerCpuStats {
                cpu_usage: Some(ContainerCpuUsage {
                    total_usage: Some(300),
                    ..Default::default()
                }),
                system_cpu_usage: Some(2_000),
                online_cpus: Some(2),
                ..Default::default()
            }),
            precpu_stats: Some(ContainerCpuStats {
                cpu_usage: Some(ContainerCpuUsage {
                    total_usage: Some(100),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut counters = HashMap::from([(
            "id".into(),
            CpuCounters {
                total_usage: 100,
                system_usage: 1_000,
            },
        )]);

        assert_eq!(
            sample_from_stats_with_counters("id", 1, &stats, &mut counters).cpu_percent,
            Some(20.0)
        );
    }
}
