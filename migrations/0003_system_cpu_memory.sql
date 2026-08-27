ALTER TABLE system_metric_samples ADD COLUMN cpu_percent REAL;
ALTER TABLE system_metric_samples ADD COLUMN memory_used_bytes INTEGER;
ALTER TABLE system_metric_samples ADD COLUMN memory_total_bytes INTEGER;
ALTER TABLE system_metric_samples ADD COLUMN memory_percent REAL;
