CREATE TABLE IF NOT EXISTS "limier_recipe" (
    "id" VARCHAR(64) PRIMARY KEY,
    "yaml" TEXT,
    "enabled" BOOLEAN NOT NULL DEFAULT true,
    "updated_by" UUID,
    "updated_at" TIMESTAMPTZ NOT NULL DEFAULT now()
);

