-- Web Push の購読。端末ごとに 1 行。id は endpoint から決まるので、同じ端末の再登録は上書きになる。
CREATE TABLE IF NOT EXISTS kotoyose.push_subscriptions (
    id text PRIMARY KEY,
    endpoint text NOT NULL UNIQUE,
    p256dh text NOT NULL,
    auth text NOT NULL,
    device text NOT NULL,
    created_at timestamptz NOT NULL,
    last_success_at timestamptz
);
