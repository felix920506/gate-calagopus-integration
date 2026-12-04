ALTER TABLE gate_meta
    DROP COLUMN IF EXISTS lan_client_cert,
    DROP COLUMN IF EXISTS lan_client_key,
    DROP COLUMN IF EXISTS lan_client_next_cert,
    DROP COLUMN IF EXISTS lan_client_next_key;
ALTER TABLE gate_gateways DROP COLUMN IF EXISTS lan_certs;
