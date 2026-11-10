-- purge_failures filters on failed_at alone; the (key, failed_at) index cannot serve it.
CREATE INDEX IF NOT EXISTS "login_failure_failed_at_idx" ON "login_failure" ("failed_at");
