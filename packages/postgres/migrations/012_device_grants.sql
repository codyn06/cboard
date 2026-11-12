-- Browser device-flow login for the CLI (#131, spec #128). A CLI starts a grant (unauthenticated),
-- the owner approves it in a signed-in browser session, and the CLI polls for the token.
-- The runtime role keeps read-only table access; every write goes through the SECURITY DEFINER
-- functions below (as in 009 to 011). Errors use SQLSTATE CB400/CB403/CB409 (from 010) plus
-- CB404 (no such grant) and CB410 (grant no longer pending).
-- Only a SHA-256 hash of the device code is stored. The new token secret is never stored in plain
-- text: the API encrypts it to the CLI's ephemeral public key before calling the approve
-- function, and the ciphertext is cleared when the poll delivers it (once).

CREATE TABLE device_grants (
 id uuid PRIMARY KEY,
 device_code_hash text NOT NULL UNIQUE CHECK (device_code_hash ~ '^[0-9a-f]{64}$'),
 -- 8 characters of A-H J-N P-Z 2-9, stored without the dash shown to people.
 user_code text NOT NULL UNIQUE CHECK (user_code ~ '^[A-HJ-NP-Z2-9]{8}$'),
 status text NOT NULL DEFAULT 'pending'
  CHECK (status IN ('pending','approved','denied','consumed')),
 client_public_key text NOT NULL,
 interval_seconds int NOT NULL CHECK (interval_seconds BETWEEN 1 AND 300),
 last_polled_at timestamptz,
 created_at timestamptz NOT NULL DEFAULT now(),
 expires_at timestamptz NOT NULL,
 approver_id uuid,
 project_id uuid REFERENCES projects(id),
 scopes text[],
 lifetime_days int,
 token_id uuid REFERENCES access_tokens(id),
 encrypted_token text
);
CREATE INDEX device_grants_expires ON device_grants(expires_at);
REVOKE ALL ON device_grants FROM PUBLIC;
GRANT SELECT ON device_grants TO cboard_runtime;

-- Creates a pending grant and drops grants that expired more than an hour ago.
CREATE FUNCTION cboard_device_start(p_id uuid, p_hash text, p_user_code text, p_public_key text,
                                    p_ttl interval, p_interval int)
 RETURNS timestamptz LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_expires timestamptz := now() + p_ttl;
BEGIN
 DELETE FROM device_grants WHERE expires_at < now() - interval '1 hour';
 INSERT INTO device_grants(id, device_code_hash, user_code, client_public_key, interval_seconds,
                           expires_at)
 VALUES (p_id, p_hash, p_user_code, p_public_key, p_interval, v_expires);
 RETURN v_expires;
END $$;

-- One poll. Returns {state: invalid|expired|denied|pending|slow_down|approved, ...}. A poll sooner
-- than the interval answers slow_down and lengthens the interval by 5 seconds (RFC 8628). An
-- approved grant is delivered once: its ciphertext is cleared and the status becomes consumed.
CREATE FUNCTION cboard_device_poll(p_hash text)
 RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 g device_grants%ROWTYPE;
 v_token_expires timestamptz;
BEGIN
 SELECT * INTO g FROM device_grants WHERE device_code_hash = p_hash FOR UPDATE;
 IF NOT FOUND OR g.status = 'consumed' THEN
  RETURN jsonb_build_object('state', 'invalid');
 END IF;
 IF g.expires_at <= now() THEN
  -- Approved but never collected: the user was told it expired, so revoke the token it minted.
  IF g.status = 'approved' THEN
   UPDATE access_tokens SET revoked_at = now() WHERE id = g.token_id AND revoked_at IS NULL;
   UPDATE device_grants SET status = 'consumed', encrypted_token = NULL WHERE id = g.id;
  END IF;
  RETURN jsonb_build_object('state', 'expired');
 END IF;
 IF g.status = 'denied' THEN
  RETURN jsonb_build_object('state', 'denied');
 END IF;
 IF g.status = 'approved' THEN
  UPDATE device_grants SET status = 'consumed', encrypted_token = NULL WHERE id = g.id;
  SELECT expires_at INTO v_token_expires FROM access_tokens WHERE id = g.token_id;
  RETURN jsonb_build_object('state', 'approved', 'encrypted_token', g.encrypted_token,
    'project_id', g.project_id, 'scopes', to_jsonb(g.scopes), 'token_id', g.token_id,
    'expires_at', v_token_expires);
 END IF;
 IF g.last_polled_at IS NOT NULL
    AND now() - g.last_polled_at < make_interval(secs => g.interval_seconds) THEN
  UPDATE device_grants SET interval_seconds = least(interval_seconds + 5, 300),
   last_polled_at = now() WHERE id = g.id RETURNING interval_seconds INTO g.interval_seconds;
  RETURN jsonb_build_object('state', 'slow_down', 'interval', g.interval_seconds);
 END IF;
 UPDATE device_grants SET last_polled_at = now() WHERE id = g.id;
 RETURN jsonb_build_object('state', 'pending', 'interval', g.interval_seconds);
END $$;

-- Approves a pending grant for the actor and issues the token through cboard_issue_token (010),
-- so the 25-token cap, the 1 to 90 day range and the viewer rule are the same as the web dialog.
-- Atomic: when issuing fails the grant stays pending.
CREATE FUNCTION cboard_device_approve(p_actor uuid, p_user_code text, p_project uuid,
                                      p_scopes text[], p_days int, p_label text, p_client uuid,
                                      p_grant uuid, p_token uuid, p_hash text, p_encrypted text)
 RETURNS timestamptz LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 g device_grants%ROWTYPE;
BEGIN
 SELECT * INTO g FROM device_grants WHERE user_code = p_user_code FOR UPDATE;
 IF NOT FOUND THEN
  RAISE EXCEPTION 'no such request' USING ERRCODE = 'CB404';
 END IF;
 IF g.status <> 'pending' OR g.expires_at <= now() THEN
  RAISE EXCEPTION 'request is no longer pending' USING ERRCODE = 'CB410';
 END IF;
 PERFORM cboard_issue_token(p_actor, p_project, p_label, p_scopes,
                            make_interval(days => p_days), p_client, p_grant, p_token, p_hash);
 UPDATE device_grants SET status = 'approved', approver_id = p_actor, project_id = p_project,
  scopes = p_scopes, lifetime_days = p_days, token_id = p_token, encrypted_token = p_encrypted
  WHERE id = g.id;
 RETURN (SELECT expires_at FROM access_tokens WHERE id = p_token);
END $$;

-- Denies a pending grant. False when there is no such pending grant.
CREATE FUNCTION cboard_device_deny(p_actor uuid, p_user_code text)
 RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
BEGIN
 IF p_actor IS NULL THEN
  RAISE EXCEPTION 'unknown user' USING ERRCODE = 'CB403';
 END IF;
 UPDATE device_grants SET status = 'denied', approver_id = p_actor
  WHERE user_code = p_user_code AND status = 'pending' AND expires_at > now();
 RETURN FOUND;
END $$;

REVOKE ALL ON FUNCTION cboard_device_start(uuid, text, text, text, interval, int),
 cboard_device_poll(text),
 cboard_device_approve(uuid, text, uuid, text[], int, text, uuid, uuid, uuid, text, text),
 cboard_device_deny(uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_device_start(uuid, text, text, text, interval, int),
 cboard_device_poll(text),
 cboard_device_approve(uuid, text, uuid, text[], int, text, uuid, uuid, uuid, text, text),
 cboard_device_deny(uuid, text) TO cboard_runtime;
