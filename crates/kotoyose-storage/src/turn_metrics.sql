ALTER TABLE kotoyose.interactions
    ADD COLUMN IF NOT EXISTS ttft_ms INTEGER,
    ADD COLUMN IF NOT EXISTS gen_ms INTEGER,
    ADD COLUMN IF NOT EXISTS gen_tokens INTEGER,
    ADD COLUMN IF NOT EXISTS gen_tokens_estimated BOOLEAN,
    -- 生成時間の出どころ (server / measured / estimated)。NULL の行は速度を出さない。
    ADD COLUMN IF NOT EXISTS gen_source TEXT;
