-- Fallback switch (STUDY D18): an admin can turn one gateway's fallback off
-- without losing its URL and Access credentials. Panel-wide switches per
-- fallback kind live in the extension settings (general.fallbacks).
ALTER TABLE gate_gateways ADD COLUMN IF NOT EXISTS fallback_enabled boolean NOT NULL DEFAULT true;
