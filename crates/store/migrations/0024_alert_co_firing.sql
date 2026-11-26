CREATE TABLE IF NOT EXISTS "alert_co_firing" (
    "team_id" UUID NOT NULL,
    "leader" TEXT NOT NULL,
    "follower" TEXT NOT NULL,
    "together" BIGINT NOT NULL,
    "leader_episodes" BIGINT NOT NULL,
    "lift" DOUBLE PRECISION NOT NULL,
    "computed_at" TIMESTAMPTZ NOT NULL,
    CONSTRAINT "alert_co_firing_pkey" PRIMARY KEY ("team_id", "leader", "follower"),
    CONSTRAINT "alert_co_firing_team_id_fkey" FOREIGN KEY ("team_id") REFERENCES "team" ("id") ON DELETE CASCADE
);
