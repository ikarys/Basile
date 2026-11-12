CREATE UNLOGGED TABLE IF NOT EXISTS "source_cache" (
    "key" VARCHAR(64) PRIMARY KEY,
    "source" VARCHAR(64) NOT NULL,
    "tool" VARCHAR(255) NOT NULL,
    "raw" TEXT NOT NULL,
    "raw_chars" BIGINT NOT NULL,
    "truncated" BOOLEAN NOT NULL,
    "fetched_at" TIMESTAMPTZ NOT NULL,
    "expires_at" TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS "source_cache_expires_at_idx" ON "source_cache" ("expires_at");

