-- Server kinds (STUDY D16): Gate routes Minecraft Java only. Eggs are
-- classified automatically; these rows hold an admin's override, per egg and
-- per server ('route' or 'exclude'). No row = follow the egg / detection.
CREATE TABLE IF NOT EXISTS gate_egg_routing (
    egg_uuid uuid PRIMARY KEY REFERENCES nest_eggs (uuid) ON DELETE CASCADE,
    routing varchar(7) NOT NULL CHECK (routing IN ('route', 'exclude'))
);
CREATE TABLE IF NOT EXISTS gate_server_routing (
    server_uuid uuid PRIMARY KEY REFERENCES servers (uuid) ON DELETE CASCADE,
    routing varchar(7) NOT NULL CHECK (routing IN ('route', 'exclude'))
);
