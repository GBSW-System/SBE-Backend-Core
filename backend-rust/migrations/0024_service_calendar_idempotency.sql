-- A service can reuse its stable event ID to retrieve the original create result.
ALTER TABLE calendar_events
    ADD COLUMN original_event_id text COLLATE "C",
    ADD CONSTRAINT calendar_events_original_event_id_valid CHECK (
        original_event_id IS NULL OR (
            source_service_id IS NOT NULL
            AND original_event_id ~ '^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$'
        )
    );

CREATE UNIQUE INDEX calendar_events_service_original_id
    ON calendar_events (source_service_id, original_event_id)
    WHERE original_event_id IS NOT NULL;
