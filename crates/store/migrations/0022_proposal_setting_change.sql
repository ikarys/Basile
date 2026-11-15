ALTER TABLE "proposal" DROP CONSTRAINT "proposal_kind_check";
ALTER TABLE "proposal" ADD CONSTRAINT "proposal_kind_check" CHECK ("kind" IN ('label_suggestion', 'rule_suggestion', 'superintendent', 'setting_change'));
