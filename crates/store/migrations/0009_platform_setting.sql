CREATE TABLE IF NOT EXISTS "platform_setting" (
    "key" VARCHAR(64) PRIMARY KEY,
    "value" BIGINT NOT NULL,
    "updated_by" UUID,
    "updated_at" TIMESTAMPTZ NOT NULL DEFAULT now()
);
