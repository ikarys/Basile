ALTER TABLE "case" DROP CONSTRAINT "case_status_check";
ALTER TABLE "case"
    ADD CONSTRAINT "case_status_check" CHECK ("status" IN ('open', 'solved', 'unsolved', 'cold', 'archived'));
