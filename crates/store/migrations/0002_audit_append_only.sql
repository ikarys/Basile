CREATE OR REPLACE FUNCTION audit_event_reject_change() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'audit_event is append-only';
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE TRIGGER audit_event_before_update_or_delete
BEFORE UPDATE OR DELETE ON audit_event
FOR EACH ROW
EXECUTE FUNCTION audit_event_reject_change();

CREATE OR REPLACE TRIGGER audit_event_before_truncate
BEFORE TRUNCATE ON audit_event
FOR EACH STATEMENT
EXECUTE FUNCTION audit_event_reject_change();
