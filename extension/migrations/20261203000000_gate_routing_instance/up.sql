-- One row: this installation's id. It is embedded in the comment of every
-- DNS record the extension owns (`calagopus-gate:<instance>:<hostname uuid>`),
-- so two installations sharing a Cloudflare zone never touch each other's
-- records. A database copied to a second panel keeps the id: change it there
-- before that panel's first sync.
CREATE TABLE IF NOT EXISTS gate_meta (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    instance_id varchar(32) NOT NULL CHECK (instance_id ~ '^[a-z0-9-]{1,32}$')
);
INSERT INTO gate_meta (singleton, instance_id)
VALUES (true, substr(md5(gen_random_uuid()::text), 1, 8))
ON CONFLICT (singleton) DO NOTHING;
