CREATE TABLE IF NOT EXISTS "llm_setting" (
    "id" BOOLEAN PRIMARY KEY DEFAULT true,
    "base_url" VARCHAR(2000) NOT NULL,
    "model" VARCHAR(200) NOT NULL,
    "api_key" BYTEA,
    "updated_at" TIMESTAMPTZ NOT NULL DEFAULT now()
);

