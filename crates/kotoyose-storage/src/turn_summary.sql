ALTER TABLE kotoyose.interactions
    ADD COLUMN IF NOT EXISTS turn_summary JSONB;
