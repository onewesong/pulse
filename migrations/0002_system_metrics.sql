CREATE TABLE system_metric_samples (
    sampled_at_ms INTEGER PRIMARY KEY NOT NULL,
    tcp_total INTEGER NOT NULL DEFAULT 0,
    tcp_established INTEGER NOT NULL DEFAULT 0,
    tcp_listen INTEGER NOT NULL DEFAULT 0,
    tcp_time_wait INTEGER NOT NULL DEFAULT 0,
    tcp_syn_sent INTEGER NOT NULL DEFAULT 0,
    tcp_syn_recv INTEGER NOT NULL DEFAULT 0,
    tcp_fin_wait1 INTEGER NOT NULL DEFAULT 0,
    tcp_fin_wait2 INTEGER NOT NULL DEFAULT 0,
    tcp_close INTEGER NOT NULL DEFAULT 0,
    tcp_close_wait INTEGER NOT NULL DEFAULT 0,
    tcp_last_ack INTEGER NOT NULL DEFAULT 0,
    tcp_closing INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_system_metric_samples_time
    ON system_metric_samples(sampled_at_ms);
