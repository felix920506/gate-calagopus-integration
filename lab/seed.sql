-- Seeds the local Calagopus DB with nodes, allocations and servers that
-- match the lab's fake backends. Idempotent. Wings is not involved: the
-- prototype only reads these tables.
BEGIN;

-- Reset the extension's data (if installed) so gatectl and the extension do
-- not both manage the lab gateways.
DO $$ BEGIN
  IF to_regclass('public.gate_gateways') IS NOT NULL THEN
    TRUNCATE gate_hostnames, gate_pending_hostnames, gate_zones, gate_edge_target_gateways, gate_edge_targets,
             gate_static_routes, gate_catch_alls, gate_links, gate_gateway_reach, gate_gateways;
    UPDATE nodes SET gate_backend_host = NULL;
    UPDATE servers SET gate_hostname_limit = 1;
    DELETE FROM settings WHERE key LIKE 'dev.felix920506.gaterouting::%';
  END IF;
  IF to_regclass('public.gate_egg_routing') IS NOT NULL THEN
    TRUNCATE gate_egg_routing, gate_server_routing;
  END IF;
END $$;

INSERT INTO locations (uuid, name) VALUES
  ('00000000-0000-4000-8000-000000000010', 'FRA'),
  ('00000000-0000-4000-8000-000000000011', 'AMS')
ON CONFLICT (uuid) DO NOTHING;

INSERT INTO nodes (uuid, location_uuid, name, url, sftp_port, memory, disk, token_id, token) VALUES
  ('00000000-0000-4000-8000-000000000020', '00000000-0000-4000-8000-000000000010', 'fra-1',  'http://10.30.0.101:8080', 2022, 32768, 512000, 'labfra1000000000', '\x01'),
  ('00000000-0000-4000-8000-000000000021', '00000000-0000-4000-8000-000000000011', 'ams-1',  'http://10.40.0.101:8080', 2022, 32768, 512000, 'labams1000000000', '\x02'),
  ('00000000-0000-4000-8000-000000000022', '00000000-0000-4000-8000-000000000011', 'zero-1', 'http://10.40.0.102:8080', 2022, 32768, 512000, 'labzero100000000', '\x03')
ON CONFLICT (uuid) DO NOTHING;

INSERT INTO node_allocations (uuid, node_uuid, ip, port) VALUES
  ('00000000-0000-4000-8000-000000000030', '00000000-0000-4000-8000-000000000020', '10.30.0.101', 25565),
  ('00000000-0000-4000-8000-000000000031', '00000000-0000-4000-8000-000000000020', '10.30.0.101', 25566),
  ('00000000-0000-4000-8000-000000000034', '00000000-0000-4000-8000-000000000020', '10.30.0.101', 25567),
  ('00000000-0000-4000-8000-000000000032', '00000000-0000-4000-8000-000000000021', '10.40.0.101', 25565),
  ('00000000-0000-4000-8000-000000000033', '00000000-0000-4000-8000-000000000022', '0.0.0.0',     25570)
ON CONFLICT (uuid) DO NOTHING;

INSERT INTO users (uuid, username, email, admin) VALUES
  ('00000000-0000-4000-8000-000000000001', 'labowner', 'labowner@example.invalid', true)
ON CONFLICT (uuid) DO NOTHING;

INSERT INTO nests (uuid, author, name) VALUES
  ('00000000-0000-4000-8000-000000000002', 'lab@example.invalid', 'Minecraft'),
  ('00000000-0000-4000-8000-000000000004', 'lab@example.invalid', 'Rust')
ON CONFLICT (uuid) DO NOTHING;

INSERT INTO nest_eggs (uuid, nest_uuid, author, name, config_files, config_startup, config_stop, config_script,
                       startup_commands, features, docker_images, file_denylist) VALUES
  ('00000000-0000-4000-8000-000000000003', '00000000-0000-4000-8000-000000000002', 'lab@example.invalid', 'Paper',
   '[]', '{"done":[")! For help, type "]}', '{"type":"command","value":"stop"}', '{"container":"debian:bookworm-slim","entrypoint":"bash","content":""}',
   '{}', '{eula,java_version,pid_limit}', '{"Java 21":"ghcr.io/pterodactyl/yolks:java_21"}', '{}'),
  -- not Minecraft Java (D16): detected as excluded
  ('00000000-0000-4000-8000-000000000005', '00000000-0000-4000-8000-000000000002', 'lab@example.invalid', 'Vanilla Bedrock',
   '[]', '{"done":["Server started."]}', '{"type":"command","value":"stop"}', '{"container":"debian:bookworm-slim","entrypoint":"bash","content":""}',
   '{}', '{}', '{"Debian":"ghcr.io/parkervcp/yolks:debian"}', '{}'),
  ('00000000-0000-4000-8000-000000000006', '00000000-0000-4000-8000-000000000004', 'lab@example.invalid', 'Rust',
   '[]', '{"done":["Server startup complete"]}', '{"type":"command","value":"quit"}', '{"container":"debian:bookworm-slim","entrypoint":"bash","content":""}',
   '{}', '{steam_disk_space}', '{"Rust":"ghcr.io/pterodactyl/games:rust"}', '{}')
ON CONFLICT (uuid) DO UPDATE SET config_stop = EXCLUDED.config_stop, config_script = EXCLUDED.config_script,
  config_startup = EXCLUDED.config_startup, features = EXCLUDED.features, docker_images = EXCLUDED.docker_images;

INSERT INTO servers (uuid, uuid_short, node_uuid, owner_uuid, egg_uuid, name, memory, swap, disk, cpu, pinned_cpus,
                     startup, image) VALUES
  ('aa010000-0000-4000-8000-000000000040', x'aa010000'::int, '00000000-0000-4000-8000-000000000020', '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000003', 'survival', 4096, 0, 10240, 200, '{}', 'java -jar server.jar', 'ghcr.io/example/paper'),
  ('aa020000-0000-4000-8000-000000000041', x'0a020000'::int, '00000000-0000-4000-8000-000000000020', '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000003', 'creative', 4096, 0, 10240, 200, '{}', 'java -jar server.jar', 'ghcr.io/example/paper'),
  ('aa030000-0000-4000-8000-000000000042', x'0a030000'::int, '00000000-0000-4000-8000-000000000021', '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000003', 'skyblock', 4096, 0, 10240, 200, '{}', 'java -jar server.jar', 'ghcr.io/example/paper'),
  ('aa040000-0000-4000-8000-000000000043', x'0a040000'::int, '00000000-0000-4000-8000-000000000022', '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000003', 'broken',   4096, 0, 10240, 200, '{}', 'java -jar server.jar', 'ghcr.io/example/paper'),
  ('aa050000-0000-4000-8000-000000000044', x'0a050000'::int, '00000000-0000-4000-8000-000000000020', '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000003', 'newbie',   4096, 0, 10240, 200, '{}', 'java -jar server.jar', 'ghcr.io/example/paper'),
  ('aa060000-0000-4000-8000-000000000045', x'0a060000'::int, '00000000-0000-4000-8000-000000000020', '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000006', 'rust-pvp', 4096, 0, 10240, 200, '{}', './RustDedicated', 'ghcr.io/pterodactyl/games:rust'),
  ('aa070000-0000-4000-8000-000000000046', x'0a070000'::int, '00000000-0000-4000-8000-000000000020', '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000005', 'bedrock',  4096, 0, 10240, 200, '{}', './bedrock_server', 'ghcr.io/parkervcp/yolks:debian')
ON CONFLICT (uuid) DO UPDATE SET node_uuid = EXCLUDED.node_uuid, egg_uuid = EXCLUDED.egg_uuid;

-- Undo transfers (lab/transfer-check.sh): back to the seeded node and
-- allocations, and drop the extra node it creates.
UPDATE servers SET allocation_uuid = NULL, destination_node_uuid = NULL, destination_allocation_uuid = NULL
WHERE uuid::text LIKE 'aa0_0000-0000-4000-8000-%';
DELETE FROM server_allocations
WHERE server_uuid::text LIKE 'aa0_0000-0000-4000-8000-%' AND uuid::text NOT LIKE '5a000000-0000-4000-8000-0000000000__';
DELETE FROM node_allocations WHERE node_uuid IN (SELECT uuid FROM nodes WHERE name = 'fra-2');
DELETE FROM nodes WHERE name = 'fra-2';

-- servers.allocation_uuid references server_allocations.uuid (not node_allocations)
INSERT INTO server_allocations (uuid, server_uuid, allocation_uuid) VALUES
  ('5a000000-0000-4000-8000-000000000030', 'aa010000-0000-4000-8000-000000000040', '00000000-0000-4000-8000-000000000030'),
  ('5a000000-0000-4000-8000-000000000031', 'aa020000-0000-4000-8000-000000000041', '00000000-0000-4000-8000-000000000031'),
  ('5a000000-0000-4000-8000-000000000032', 'aa030000-0000-4000-8000-000000000042', '00000000-0000-4000-8000-000000000032'),
  ('5a000000-0000-4000-8000-000000000033', 'aa040000-0000-4000-8000-000000000043', '00000000-0000-4000-8000-000000000033'),
  ('5a000000-0000-4000-8000-000000000034', 'aa050000-0000-4000-8000-000000000044', '00000000-0000-4000-8000-000000000034')
ON CONFLICT (allocation_uuid) DO NOTHING;

UPDATE servers s SET allocation_uuid = sa.uuid
FROM server_allocations sa
WHERE sa.server_uuid = s.uuid AND s.allocation_uuid IS NULL AND sa.uuid::text LIKE '5a000000-%'
  AND s.uuid::text LIKE 'aa0_0000-0000-4000-8000-%';

COMMIT;
