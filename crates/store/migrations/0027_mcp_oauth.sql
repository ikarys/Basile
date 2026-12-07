CREATE TABLE IF NOT EXISTS "mcp_oauth_state" (
    "state_hash" VARCHAR(64) PRIMARY KEY,
    "source_id" VARCHAR(64) NOT NULL,
    "owner" UUID CONSTRAINT "mcp_oauth_state_owner_fkey" REFERENCES "app_user" ("id") ON DELETE CASCADE,
    "started_by" UUID NOT NULL CONSTRAINT "mcp_oauth_state_started_by_fkey" REFERENCES "app_user" ("id") ON DELETE CASCADE,
    "pkce" BYTEA NOT NULL,
    "return_to" VARCHAR(512) NOT NULL,
    "created_at" TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS "mcp_oauth_state_owner_idx" ON "mcp_oauth_state" ("owner");

CREATE INDEX IF NOT EXISTS "mcp_oauth_state_started_by_idx" ON "mcp_oauth_state" ("started_by");

CREATE TABLE IF NOT EXISTS "mcp_oauth_token" (
    "id" UUID PRIMARY KEY,
    "source_id" VARCHAR(64) NOT NULL,
    "user_id" UUID CONSTRAINT "mcp_oauth_token_user_id_fkey" REFERENCES "app_user" ("id") ON DELETE CASCADE,
    "credentials" BYTEA NOT NULL,
    "connected_by" UUID CONSTRAINT "mcp_oauth_token_connected_by_fkey" REFERENCES "app_user" ("id") ON DELETE SET NULL,
    "connected_at" TIMESTAMPTZ NOT NULL,
    "needs_reconnect" BOOLEAN NOT NULL DEFAULT false
);

CREATE INDEX IF NOT EXISTS "mcp_oauth_token_user_id_idx" ON "mcp_oauth_token" ("user_id");

CREATE INDEX IF NOT EXISTS "mcp_oauth_token_connected_by_idx" ON "mcp_oauth_token" ("connected_by");

ALTER TABLE "mcp_server" ADD COLUMN "auth" VARCHAR(16) NOT NULL DEFAULT 'headers';

ALTER TABLE "mcp_server" ADD COLUMN "oauth_client" BYTEA;

ALTER TABLE "run" ADD COLUMN "requested_by" UUID CONSTRAINT "run_requested_by_fkey" REFERENCES "app_user" ("id") ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS "run_requested_by_idx" ON "run" ("requested_by");

ALTER TABLE "mcp_server"
    ADD CONSTRAINT "mcp_server_auth_check" CHECK ("auth" IN ('headers', 'oauth'));

ALTER TABLE "mcp_oauth_state"
    ADD CONSTRAINT "mcp_oauth_state_source_id_fkey"
    FOREIGN KEY ("source_id") REFERENCES "mcp_server" ("id") ON DELETE CASCADE;

ALTER TABLE "mcp_oauth_token"
    ADD CONSTRAINT "mcp_oauth_token_source_id_fkey"
    FOREIGN KEY ("source_id") REFERENCES "mcp_server" ("id") ON DELETE CASCADE;

-- One token per (source, owner); NULLS NOT DISTINCT makes the source token (user_id NULL) unique too.
ALTER TABLE "mcp_oauth_token"
    ADD CONSTRAINT "mcp_oauth_token_source_user_key" UNIQUE NULLS NOT DISTINCT ("source_id", "user_id");
