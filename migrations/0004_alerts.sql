CREATE TABLE alert_channels (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    webhook TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    revision INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE alert_rules (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'host_cpu', 'host_memory', 'container_cpu', 'container_memory', 'oom', 'non_zero_exit'
    )),
    container_id TEXT,
    threshold REAL,
    duration_seconds INTEGER,
    channel_id INTEGER NOT NULL REFERENCES alert_channels(id),
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    revision INTEGER NOT NULL DEFAULT 1,
    CHECK (
        (kind IN ('oom', 'non_zero_exit') AND threshold IS NULL AND duration_seconds IS NULL)
        OR (kind NOT IN ('oom', 'non_zero_exit') AND threshold IS NOT NULL AND threshold >= 0
            AND duration_seconds IS NOT NULL AND duration_seconds BETWEEN 1 AND 2592000)
    ),
    CHECK (kind NOT IN ('host_cpu', 'host_memory') OR container_id IS NULL)
);

CREATE INDEX alert_rules_channel_idx ON alert_rules(channel_id);

CREATE TABLE alert_metric_states (
    rule_id INTEGER NOT NULL REFERENCES alert_rules(id) ON DELETE CASCADE,
    target_id TEXT NOT NULL,
    rule_revision INTEGER NOT NULL,
    elapsed_ms INTEGER NOT NULL CHECK (elapsed_ms >= 0),
    firing INTEGER NOT NULL CHECK (firing IN (0, 1)),
    PRIMARY KEY (rule_id, target_id)
);
