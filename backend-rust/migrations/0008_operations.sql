INSERT INTO permissions(code,name,is_system) VALUES
 ('core.ops.read','운영 상태 조회',TRUE),
 ('core.audit.read','감사 기록 조회',TRUE),
 ('core.privacy.audit.read','개인정보 열람 이력 조회',TRUE);

ALTER TABLE service_accounts ADD COLUMN credential_revision BIGINT NOT NULL DEFAULT 1 CHECK (credential_revision > 0);
ALTER TABLE maintenance_windows ADD COLUMN revision BIGINT NOT NULL DEFAULT 1 CHECK (revision > 0);
ALTER TABLE feature_flags ADD COLUMN revision BIGINT NOT NULL DEFAULT 1 CHECK (revision > 0);
ALTER TABLE feature_flags DROP CONSTRAINT feature_flags_code_key;
CREATE UNIQUE INDEX uq_feature_flag_global ON feature_flags(code) WHERE service_id IS NULL;
CREATE UNIQUE INDEX uq_feature_flag_service ON feature_flags(service_id,code) WHERE service_id IS NOT NULL;
ALTER TABLE jobs ADD COLUMN last_redrive_attempt BIGINT;

-- 최상위 object, properties의 단일 type, required, additionalProperties(boolean)를 지원한다.
-- 지원하지 않는 키워드는 거절하여 호출자가 무시된 제약을 유효하다고 오해하지 않게 한다.
CREATE FUNCTION sbe_supported_config_schema(s jsonb) RETURNS boolean
LANGUAGE plpgsql IMMUTABLE STRICT AS $$
DECLARE field record; required_key jsonb;
BEGIN
  IF jsonb_typeof(s) <> 'object' THEN RETURN false; END IF;
  IF s->>'type' IS DISTINCT FROM 'object'
     OR s - ARRAY['type','properties','required','additionalProperties'] <> '{}'::jsonb
     OR (s ? 'properties' AND jsonb_typeof(s->'properties') <> 'object')
     OR (s ? 'required' AND jsonb_typeof(s->'required') <> 'array')
     OR (s ? 'additionalProperties' AND jsonb_typeof(s->'additionalProperties') <> 'boolean')
  THEN RETURN false; END IF;
  FOR field IN SELECT * FROM jsonb_each(s->'properties') LOOP
    IF jsonb_typeof(field.value) <> 'object' THEN RETURN false; END IF;
    IF field.value - 'type' <> '{}'::jsonb OR NOT field.value ? 'type'
       OR COALESCE(field.value->>'type','') NOT IN ('object','array','string','integer','number','boolean','null')
    THEN RETURN false; END IF;
  END LOOP;
  FOR required_key IN SELECT * FROM jsonb_array_elements(s->'required') LOOP
    IF jsonb_typeof(required_key) <> 'string' THEN RETURN false; END IF;
  END LOOP;
  RETURN true;
END $$;

CREATE FUNCTION sbe_matches_config_schema(s jsonb, v jsonb) RETURNS boolean
LANGUAGE plpgsql IMMUTABLE STRICT AS $$
DECLARE field record; kind text; item text;
BEGIN
  IF jsonb_typeof(v) <> 'object' THEN RETURN false; END IF;
  FOR item IN SELECT * FROM jsonb_array_elements_text(s->'required') LOOP
    IF NOT v ? item THEN RETURN false; END IF;
  END LOOP;
  FOR field IN SELECT * FROM jsonb_each(v) LOOP
    kind := s->'properties'->field.key->>'type';
    IF kind IS NULL THEN
      IF s->'additionalProperties' = 'false'::jsonb THEN RETURN false; END IF;
    ELSIF kind='integer' THEN
      IF jsonb_typeof(field.value)<>'number' THEN RETURN false; END IF;
      IF trunc(field.value::numeric) <> field.value::numeric THEN RETURN false; END IF;
    ELSIF jsonb_typeof(field.value)<>kind THEN RETURN false; END IF;
  END LOOP;
  RETURN true;
END $$;
ALTER TABLE services
  ADD COLUMN configuration_schema JSONB CHECK (sbe_supported_config_schema(configuration_schema)),
  ADD COLUMN schema_revision BIGINT NOT NULL DEFAULT 0 CHECK (schema_revision>=0),
  ADD CONSTRAINT chk_service_config_schema CHECK (sbe_matches_config_schema(configuration_schema,COALESCE(configuration,'{}'::jsonb)));
