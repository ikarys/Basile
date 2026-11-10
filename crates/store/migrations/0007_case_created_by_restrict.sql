-- Deleting a user must not wipe a team's investigation history.
ALTER TABLE "case" DROP CONSTRAINT "case_created_by_fkey";
ALTER TABLE "case" ADD CONSTRAINT "case_created_by_fkey" FOREIGN KEY ("created_by") REFERENCES "app_user" ("id") ON DELETE RESTRICT;
