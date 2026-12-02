-- Gate routing: gateways, their graph, edge targets, zones and hostnames.

CREATE TABLE IF NOT EXISTS gate_gateways (
    uuid uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name varchar(64) UNIQUE NOT NULL,
    api_url varchar(255) NOT NULL,
    api_token text NULL,                         -- encrypted with the panel key (base64)
    upstream_address varchar(255) UNIQUE NOT NULL, -- host:port other gateways dial
    egress_ips text[] NOT NULL DEFAULT '{}',
    reach_mode varchar(8) NOT NULL DEFAULT 'none', -- none | all | some
    mode varchar(8) NOT NULL DEFAULT 'observe',    -- observe | managed
    detected jsonb NULL,                           -- last probe: version, lite, inbound mode, trusted proxies
    known_hosts text[] NOT NULL DEFAULT '{}',      -- hostnames it last carried (used while unreachable)
    last_sync_at timestamptz NULL,
    last_error text NULL,
    created timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS gate_gateway_reach (
    gateway_uuid uuid NOT NULL REFERENCES gate_gateways (uuid) ON DELETE CASCADE,
    node_uuid uuid NULL REFERENCES nodes (uuid) ON DELETE CASCADE,
    location_uuid uuid NULL REFERENCES locations (uuid) ON DELETE CASCADE,
    CHECK ((node_uuid IS NULL) <> (location_uuid IS NULL))
);

CREATE TABLE IF NOT EXISTS gate_links (
    from_gateway uuid NOT NULL REFERENCES gate_gateways (uuid) ON DELETE CASCADE,
    to_gateway uuid NOT NULL REFERENCES gate_gateways (uuid) ON DELETE CASCADE,
    priority integer NOT NULL DEFAULT 0,
    PRIMARY KEY (from_gateway, to_gateway),
    CHECK (from_gateway <> to_gateway)
);

-- Operator-managed DNS names whose A/AAAA records point at ingress gateways.
CREATE TABLE IF NOT EXISTS gate_edge_targets (
    uuid uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name varchar(253) UNIQUE NOT NULL
);

CREATE TABLE IF NOT EXISTS gate_edge_target_gateways (
    target_uuid uuid NOT NULL REFERENCES gate_edge_targets (uuid) ON DELETE CASCADE,
    gateway_uuid uuid NOT NULL REFERENCES gate_gateways (uuid) ON DELETE RESTRICT,
    PRIMARY KEY (target_uuid, gateway_uuid)
);

CREATE TABLE IF NOT EXISTS gate_zones (
    name varchar(253) PRIMARY KEY,               -- may be below the Cloudflare zone apex
    cf_zone_id varchar(64) NOT NULL,
    default_target_uuid uuid NOT NULL REFERENCES gate_edge_targets (uuid) ON DELETE RESTRICT,
    is_default boolean NOT NULL DEFAULT false    -- zone used for generated hostnames
);

CREATE TABLE IF NOT EXISTS gate_hostnames (
    uuid uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    server_uuid uuid NOT NULL REFERENCES servers (uuid) ON DELETE CASCADE,
    hostname varchar(253) UNIQUE NOT NULL,
    source varchar(10) NOT NULL,                 -- admin | generated | imported
    target_uuid uuid NOT NULL REFERENCES gate_edge_targets (uuid) ON DELETE RESTRICT,
    allocation_uuid uuid NULL REFERENCES node_allocations (uuid) ON DELETE SET NULL, -- NULL = primary
    route_overrides jsonb NOT NULL DEFAULT '{}',
    adopt_dns boolean NOT NULL DEFAULT false,    -- import: adopt/convert existing records
    dns_state varchar(10) NOT NULL DEFAULT 'pending', -- pending | synced | conflict | error | external
    dns_error text NULL,
    created timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS gate_hostnames_server_idx ON gate_hostnames (server_uuid);

-- Verbatim routes kept per gateway (e.g. imported globs), before the catch-all.
CREATE TABLE IF NOT EXISTS gate_static_routes (
    gateway_uuid uuid NOT NULL REFERENCES gate_gateways (uuid) ON DELETE CASCADE,
    position integer NOT NULL,
    route jsonb NOT NULL,
    source varchar(10) NOT NULL,                 -- imported | admin
    PRIMARY KEY (gateway_uuid, position)
);

CREATE TABLE IF NOT EXISTS gate_catch_alls (
    gateway_uuid uuid PRIMARY KEY REFERENCES gate_gateways (uuid) ON DELETE CASCADE,
    route jsonb NOT NULL
);

-- Servers waiting for an admin to assign a hostname.
CREATE TABLE IF NOT EXISTS gate_pending_hostnames (
    server_uuid uuid PRIMARY KEY REFERENCES servers (uuid) ON DELETE CASCADE,
    created timestamptz NOT NULL DEFAULT now(),
    deadline timestamptz NULL,                   -- NULL = wait for an admin forever
    note text NULL
);

ALTER TABLE servers ADD COLUMN IF NOT EXISTS gate_hostname_limit integer NOT NULL DEFAULT 1;
ALTER TABLE nodes ADD COLUMN IF NOT EXISTS gate_backend_host varchar(255) NULL;
