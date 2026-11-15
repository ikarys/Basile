CREATE TABLE "proposal" (
    "id" UUID PRIMARY KEY,
    "kind" TEXT NOT NULL CONSTRAINT "proposal_kind_check" CHECK ("kind" IN ('label_suggestion')),
    "team_id" UUID NULL CONSTRAINT "proposal_team_id_fkey" REFERENCES "team" ("id") ON DELETE CASCADE,
    "case_id" UUID NULL CONSTRAINT "proposal_case_id_fkey" REFERENCES "case" ("id") ON DELETE SET NULL,
    "run_id" UUID NULL CONSTRAINT "proposal_run_id_fkey" REFERENCES "run" ("id") ON DELETE SET NULL,
    "fingerprint" TEXT NOT NULL,
    "payload" JSONB NOT NULL,
    "justification" BIGINT[] NOT NULL DEFAULT '{}',
    "status" TEXT NOT NULL DEFAULT 'pending' CONSTRAINT "proposal_status_check" CHECK ("status" IN ('pending', 'approved', 'rejected')),
    "decided_by" TEXT NULL,
    "decided_at" TIMESTAMPTZ NULL,
    "created_at" TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX "proposal_fingerprint_key" ON "proposal" ("team_id", "kind", "fingerprint") NULLS NOT DISTINCT;
CREATE INDEX "proposal_case_id_idx" ON "proposal" ("case_id");
CREATE INDEX "proposal_status_created_at_idx" ON "proposal" ("status", "created_at");
