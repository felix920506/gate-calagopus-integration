-- The route each gateway last carried for each hostname, so that while a
-- gateway is unreachable the panel can tell whether that route still serves
-- the hostname (an allocation may have changed since).
ALTER TABLE gate_gateways ADD COLUMN IF NOT EXISTS known_routes jsonb;
