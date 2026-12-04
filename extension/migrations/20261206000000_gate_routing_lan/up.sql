-- LAN control channel (STUDY D17): self-signed TLS with no CA. Each gateway
-- row holds the certificate(s) the panel accepts from it on the primary URL
-- (public, PEM); gate_meta holds the panel's TLS client certificate, which
-- gateways trust, plus an optional next one during a rotation. The private
-- keys are encrypted with the panel key (base64), like the API tokens.
ALTER TABLE gate_gateways ADD COLUMN IF NOT EXISTS lan_certs text NULL;
ALTER TABLE gate_meta
    ADD COLUMN IF NOT EXISTS lan_client_cert text NULL,
    ADD COLUMN IF NOT EXISTS lan_client_key text NULL,
    ADD COLUMN IF NOT EXISTS lan_client_next_cert text NULL,
    ADD COLUMN IF NOT EXISTS lan_client_next_key text NULL;
