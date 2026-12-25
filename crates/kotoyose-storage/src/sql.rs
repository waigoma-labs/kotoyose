//! SQL の実行部分。リポジトリは SQL と値だけを渡し、PostgreSQL と SQLite のどちらで動くかを知らない。
//!
//! SQL は PostgreSQL の書き方で 1 つだけ書く。`$1` は両方で番号として使え、同じ番号を繰り返せる。表は `kotoyose.` を
//! 付けて書く (SQLite では、ファイルをこの名前で ATTACH する)。SQLite に渡すときだけ、`to_sqlite` が決まった書き方を
//! 置き換える。それで足りない文は、`Dialect` で分けて書く。
use crate::error::Result;
use chrono::{DateTime, SubsecRound, Utc};
use sqlx::{
    Arguments, FromRow, PgConnection, PgPool, Postgres, Sqlite, SqliteConnection, SqlitePool,
    Transaction,
    postgres::{PgArguments, PgRow},
    sqlite::{SqliteArguments, SqliteRow},
};
use std::{borrow::Cow, fmt::Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Sqlite,
}

/// Rust の `str::trim` が空白とみなす文字 (White_Space 属性)。
const BLANKS: &[u32] = &[
    0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004,
    0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
];

/// 同じ意味の式を、それぞれの DB の書き方で返す。`column` と `param` は SQL の断片で、利用者の値を入れない。
impl Dialect {
    /// JSON の `key` が文字列か。
    pub fn json_is_text(self, column: &str, key: &str) -> String {
        match self {
            Self::Postgres => format!("jsonb_typeof({column}->'{key}') = 'string'"),
            Self::Sqlite => format!("json_type({column}, '$.{key}') = 'text'"),
        }
    }

    /// JSON の `key` が数値か。
    pub fn json_is_number(self, column: &str, key: &str) -> String {
        match self {
            Self::Postgres => format!("jsonb_typeof({column}->'{key}') = 'number'"),
            Self::Sqlite => format!("json_type({column}, '$.{key}') IN ('integer', 'real')"),
        }
    }

    /// JSON のオブジェクト `column` に `param` のオブジェクトを重ねる。最上位のキーだけを置き換える。
    /// `column` がオブジェクトでなければ、空のものに重ねる。
    pub fn json_merge(self, column: &str, param: &str) -> String {
        match self {
            Self::Postgres => format!(
                "(CASE WHEN jsonb_typeof({column}) = 'object' THEN {column} ELSE '{{}}'::jsonb END) || {param}::jsonb"
            ),
            Self::Sqlite => format!(
                "(SELECT json_group_object(k, json(v)) FROM (
                    SELECT key AS k, {column} -> key AS v FROM json_each({column})
                    WHERE json_type({column}) = 'object' AND key NOT IN (SELECT key FROM json_each({param}))
                    UNION ALL SELECT key, {param} -> key FROM json_each({param})))"
            ),
        }
    }

    /// JSON のオブジェクトの配列 `param` を、`(列名, PostgreSQL の型)` の表 `name` として読む。
    pub fn json_rows(self, param: &str, name: &str, columns: &[(&str, &str)]) -> String {
        let list = |column: &dyn Fn(&str, &str) -> String| {
            let columns: Vec<_> = columns.iter().map(|(c, ty)| column(c, ty)).collect();
            columns.join(", ")
        };
        match self {
            Self::Postgres => format!(
                "jsonb_to_recordset({param}::jsonb) AS {name}({})",
                list(&|column, ty| format!("{column} {ty}"))
            ),
            Self::Sqlite => format!(
                "(SELECT {} FROM json_each({param})) AS {name}",
                list(&|column, ty| {
                    let arrow = if ty == "jsonb" { "->" } else { "->>" };
                    format!("value {arrow} '{column}' AS {column}")
                })
            ),
        }
    }

    /// 空白だけでない文字列か。Rust の `str::trim` と同じ空白を見る。
    pub fn non_blank(self, text: &str) -> String {
        match self {
            Self::Postgres => {
                let blanks: String = BLANKS.iter().map(|c| format!("\\u{c:04x}")).collect();
                format!("({text}) ~ '[^{blanks}]'")
            }
            Self::Sqlite => {
                let blanks: Vec<_> = BLANKS.iter().map(u32::to_string).collect();
                format!("trim({text}, char({})) <> ''", blanks.join(","))
            }
        }
    }

    /// 2 つの時刻の差 (ミリ秒の整数)。`integer` に収まらない分は最大値にする。
    pub fn elapsed_ms(self, from: &str, to: &str) -> String {
        match self {
            Self::Postgres => {
                format!("LEAST(2147483647, EXTRACT(EPOCH FROM ({to}-{from}))*1000)::integer")
            }
            Self::Sqlite => format!(
                "MIN(2147483647, CAST(round((unixepoch({to}, 'subsec') - unixepoch({from}, 'subsec')) * 1000) AS INTEGER))"
            ),
        }
    }

    /// グループの中で `order` の順に並べた、最初の行の値。
    pub fn first(self, column: &str, order: &str) -> String {
        match self {
            Self::Postgres => format!("(array_agg({column} ORDER BY {order}))[1]"),
            Self::Sqlite => format!("json_group_array({column} ORDER BY {order}) ->> 0"),
        }
    }

    /// 時刻を UTC の 1 時間の始まりに切り捨てる。
    pub fn hour_of(self, time: &str) -> String {
        match self {
            Self::Postgres => {
                format!("date_trunc('hour', {time} AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'")
            }
            Self::Sqlite => format!("strftime('%Y-%m-%dT%H:00:00+00:00', {time})"),
        }
    }
}

/// `($1,$2),($3,$4)` のような、`rows` 行 `columns` 列ぶんの置き場。
pub fn values_list(rows: usize, columns: usize) -> String {
    let row = |row: usize| {
        let list: Vec<_> = (1..=columns)
            .map(|column| format!("${}", row * columns + column))
            .collect();
        format!("({})", list.join(","))
    };
    (0..rows).map(row).collect::<Vec<_>>().join(",")
}

/// JSON の中で SQLite の時刻の列と比べるための文字列。PostgreSQL も同じ文字列を読める。
pub fn time_text(at: DateTime<Utc>) -> String {
    at.trunc_subsecs(6)
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false)
}

/// 文字列の一覧の列。PostgreSQL では `text[]`、SQLite では JSON の配列。
#[derive(Debug, Default)]
pub struct TextList(pub Vec<String>);

impl From<TextList> for Vec<String> {
    fn from(list: TextList) -> Self {
        list.0
    }
}
impl sqlx::Type<Postgres> for TextList {
    fn type_info() -> sqlx::postgres::PgTypeInfo {
        <Vec<String> as sqlx::Type<Postgres>>::type_info()
    }
    fn compatible(ty: &sqlx::postgres::PgTypeInfo) -> bool {
        <Vec<String> as sqlx::Type<Postgres>>::compatible(ty)
    }
}
impl sqlx::Type<Sqlite> for TextList {
    fn type_info() -> sqlx::sqlite::SqliteTypeInfo {
        <str as sqlx::Type<Sqlite>>::type_info()
    }
}
impl<'r> sqlx::Decode<'r, Postgres> for TextList {
    fn decode(
        value: sqlx::postgres::PgValueRef<'r>,
    ) -> std::result::Result<Self, sqlx::error::BoxDynError> {
        <Vec<String> as sqlx::Decode<Postgres>>::decode(value).map(Self)
    }
}
impl<'r> sqlx::Decode<'r, Sqlite> for TextList {
    fn decode(
        value: sqlx::sqlite::SqliteValueRef<'r>,
    ) -> std::result::Result<Self, sqlx::error::BoxDynError> {
        let text = <&str as sqlx::Decode<Sqlite>>::decode(value)?;
        Ok(Self(serde_json::from_str(text)?))
    }
}

/// PostgreSQL の書き方を SQLite のものにする。扱うのはここにある形だけ:
/// - `= ANY($n)` は、JSON の配列で渡した一覧の中を探す。
/// - `::型` を外す (SQLite の値は型を持って渡る)。`::text[]` などの配列も同じ。
/// - `now()` は、呼び出し側が最後に足す引数 `$now` にする。
/// - `FOR UPDATE` と `FOR SHARE` を外す (`begin` か、1 つの文の間は書き込みを独占している)。
/// - 照合順序 `"C"` を外す (既定がバイト順)。`LATERAL` も外す。
/// - `ILIKE`・`GREATEST`・`LEAST`・`strpos` は、同じ働きの名前にする。`LIKE` が大文字と小文字を同じに扱うのは
///   ASCII だけ。
///
/// 文字列リテラルの中は変えない。
fn to_sqlite(sql: &str, now: usize) -> String {
    let mut out = String::with_capacity(sql.len());
    for (index, part) in sql.split('\'').enumerate() {
        if index > 0 {
            out.push('\'');
        }
        // 引用符で区切ると、奇数番目が文字列の中になる (`''` は空の部分を挟むだけで、偶奇は合う)。
        if index % 2 == 1 {
            out.push_str(part);
        } else {
            rewrite_code(part, now, &mut out);
        }
    }
    out
}

const SQLITE_NAMES: &[(&str, &str)] = &[
    ("FOR UPDATE", ""),
    ("FOR SHARE", ""),
    ("COLLATE \"C\"", ""),
    ("LATERAL ", ""),
    ("ILIKE", "LIKE"),
    ("GREATEST(", "MAX("),
    ("LEAST(", "MIN("),
    ("strpos(", "instr("),
];

fn rewrite_code(code: &str, now: usize, out: &mut String) {
    let mut rest = code;
    while let Some(c) = rest.chars().next() {
        if let Some(cast) = rest.strip_prefix("::") {
            let end = cast
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(cast.len());
            rest = cast[end..].strip_prefix("[]").unwrap_or(&cast[end..]);
        } else if let Some((n, after)) = any_parameter(rest) {
            out.truncate(out.trim_end().len());
            let _ = write!(out, " IN (SELECT value FROM json_each(${n}))");
            rest = after;
        } else if let Some(after) = strip_keyword(rest, "now()") {
            let _ = write!(out, "${now}");
            rest = after;
        } else if let Some((name, after)) = SQLITE_NAMES
            .iter()
            .find_map(|(from, to)| Some((to, strip_keyword(rest, from)?)))
        {
            out.push_str(name);
            rest = after;
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
}

fn strip_keyword<'a>(code: &'a str, keyword: &str) -> Option<&'a str> {
    code.get(..keyword.len())
        .filter(|head| head.eq_ignore_ascii_case(keyword))
        .map(|_| &code[keyword.len()..])
}

/// `= ANY($n)` か `= ANY($n::型[])` の番号と、その後ろ。
fn any_parameter(code: &str) -> Option<(&str, &str)> {
    let list = strip_keyword(code.strip_prefix('=')?.trim_start(), "ANY($")?;
    let (inside, after) = list.split_once(')')?;
    let number = inside.split("::").next()?;
    number
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then_some((number, after))
}

/// SQL に渡す値。NULL にも型があるのは、PostgreSQL が型の合わない NULL を断るため。
#[derive(Clone, Debug)]
pub enum Value {
    Text(Option<String>),
    Int(Option<i64>),
    Bool(Option<bool>),
    Time(Option<DateTime<Utc>>),
    Json(Option<serde_json::Value>),
    Bytes(Option<Vec<u8>>),
    /// PostgreSQL では `text[]`、SQLite では JSON の配列。
    Texts(Vec<String>),
    /// PostgreSQL では `bigint[]`、SQLite では JSON の配列。
    Ints(Vec<i64>),
}

macro_rules! value_from {
    ($($from:ty => $variant:ident, $convert:expr;)*) => {$(
        impl From<$from> for Value {
            fn from(value: $from) -> Self {
                Self::$variant(Some($convert(value)))
            }
        }
        impl From<Option<$from>> for Value {
            fn from(value: Option<$from>) -> Self {
                Self::$variant(value.map($convert))
            }
        }
    )*};
}
value_from! {
    &str => Text, str::to_owned;
    &String => Text, String::clone;
    String => Text, |value| value;
    i64 => Int, |value| value;
    i32 => Int, i64::from;
    bool => Bool, |value| value;
    DateTime<Utc> => Time, |value| value;
    &serde_json::Value => Json, serde_json::Value::clone;
    serde_json::Value => Json, |value| value;
    &[u8] => Bytes, <[u8]>::to_vec;
    Vec<u8> => Bytes, |value| value;
}
impl From<&Option<String>> for Value {
    fn from(value: &Option<String>) -> Self {
        Self::Text(value.clone())
    }
}
impl From<&Vec<String>> for Value {
    fn from(value: &Vec<String>) -> Self {
        Self::Texts(value.clone())
    }
}
impl From<Vec<&str>> for Value {
    fn from(value: Vec<&str>) -> Self {
        Self::Texts(value.into_iter().map(str::to_owned).collect())
    }
}
impl From<&[&str]> for Value {
    fn from(value: &[&str]) -> Self {
        Self::from(value.to_vec())
    }
}
impl From<&Vec<i64>> for Value {
    fn from(value: &Vec<i64>) -> Self {
        Self::Ints(value.clone())
    }
}
impl From<&[i64]> for Value {
    fn from(value: &[i64]) -> Self {
        Self::Ints(value.to_vec())
    }
}
impl From<&[String]> for Value {
    fn from(value: &[String]) -> Self {
        Self::Texts(value.to_vec())
    }
}

fn pg_arguments(values: Vec<Value>) -> Result<PgArguments> {
    let mut args = PgArguments::default();
    for value in values {
        match value {
            Value::Text(value) => args.add(value),
            Value::Int(value) => args.add(value),
            Value::Bool(value) => args.add(value),
            Value::Time(value) => args.add(value),
            Value::Json(value) => args.add(value),
            Value::Bytes(value) => args.add(value),
            Value::Texts(value) => args.add(value),
            Value::Ints(value) => args.add(value),
        }
        .map_err(sqlx::Error::Encode)?;
    }
    Ok(args)
}

/// SQLite 用に書き換えた文と引数。
fn for_sqlite(sql: &str, mut values: Vec<Value>) -> Result<(String, SqliteArguments<'static>)> {
    let now = values.len() + 1;
    let marker = format!("${now}");
    let sql = to_sqlite(sql, now);
    if sql.contains(&marker) {
        values.push(Utc::now().into());
    }
    Ok((sql, sqlite_arguments(values)?))
}

fn sqlite_arguments(values: Vec<Value>) -> Result<SqliteArguments<'static>> {
    let mut args = SqliteArguments::default();
    for value in values {
        match value {
            Value::Text(value) => args.add(value),
            Value::Int(value) => args.add(value),
            Value::Bool(value) => args.add(value),
            Value::Time(value) => args.add(value.map(|at| at.trunc_subsecs(6))),
            Value::Json(value) => args.add(value),
            Value::Bytes(value) => args.add(value),
            Value::Texts(value) => args.add(serde_json::to_string(&value)?),
            Value::Ints(value) => args.add(serde_json::to_string(&value)?),
        }
        .map_err(sqlx::Error::Encode)?;
    }
    Ok(args)
}

/// tokio の時計の扱い。
///
/// SQLite は別のスレッドで動くので、時計を止めた試験 (`start_paused`) では、tokio が「待つだけ」とみなして時計を
/// 進め、SQL の途中で時間切れになる。blocking の処理が動いている間は進めないので、プロセスの中だけの DB では、
/// SQL が終わるまで blocking の処理を 1 つ置く。
#[derive(Clone, Copy, Debug)]
pub enum Clock {
    Free,
    HoldWhileRunning,
}

/// 捨てると、置いていた blocking の処理が終わる。
struct ClockHold(#[allow(dead_code)] std::sync::mpsc::Sender<()>);

impl Clock {
    fn hold(self) -> Option<ClockHold> {
        match self {
            Self::Free => None,
            Self::HoldWhileRunning => {
                let (hold, released) = std::sync::mpsc::channel();
                tokio::task::spawn_blocking(move || {
                    let _ = released.recv();
                });
                Some(ClockHold(hold))
            }
        }
    }
}

/// 接続先。`&Db` はそのまま、`&mut Tx` はそのトランザクションの中で実行する。
pub enum Target<'a> {
    PgPool(&'a PgPool),
    PgConnection(&'a mut PgConnection),
    SqlitePool(&'a SqlitePool, Clock),
    SqliteConnection(&'a mut SqliteConnection, Clock),
}

#[derive(Clone, Debug)]
pub enum Db {
    Postgres(PgPool),
    Sqlite(SqlitePool, Clock),
}

impl Db {
    pub fn dialect(&self) -> Dialect {
        match self {
            Self::Postgres(_) => Dialect::Postgres,
            Self::Sqlite(..) => Dialect::Sqlite,
        }
    }

    /// 読むだけのトランザクション。始めた時点の内容だけが見え、ほかの書き込みを待たせない。
    pub async fn begin_read(&self) -> Result<Tx> {
        Ok(match self {
            Self::Postgres(pool) => Tx::Postgres(
                pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                    .await?,
            ),
            Self::Sqlite(pool, clock) => {
                let _hold = clock.hold();
                Tx::Sqlite(pool.begin().await?, *clock)
            }
        })
    }

    /// SQLite では書き込みの権利を先に取る。読んでから書くまでに、ほかの書き込みが挟まらない。
    pub async fn begin(&self) -> Result<Tx> {
        Ok(match self {
            Self::Postgres(pool) => Tx::Postgres(pool.begin().await?),
            Self::Sqlite(pool, clock) => {
                let _hold = clock.hold();
                Tx::Sqlite(pool.begin_with("BEGIN IMMEDIATE").await?, *clock)
            }
        })
    }
}

pub enum Tx {
    Postgres(Transaction<'static, Postgres>),
    Sqlite(Transaction<'static, Sqlite>, Clock),
}

impl Tx {
    /// 同じ名前の処理を、このトランザクションが終わるまで 1 つずつにする。SQLite は `begin` で済んでいる。
    pub async fn lock(&mut self, name: &str) -> Result<()> {
        if let Self::Postgres(tx) = self {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(name)
                .execute(&mut **tx)
                .await?;
        }
        Ok(())
    }

    pub async fn commit(self) -> Result<()> {
        match self {
            Self::Postgres(tx) => tx.commit().await?,
            Self::Sqlite(tx, clock) => {
                let _hold = clock.hold();
                tx.commit().await?;
            }
        }
        Ok(())
    }
}

impl<'a> From<&'a Db> for Target<'a> {
    fn from(db: &'a Db) -> Self {
        match db {
            Db::Postgres(pool) => Self::PgPool(pool),
            Db::Sqlite(pool, clock) => Self::SqlitePool(pool, *clock),
        }
    }
}
impl<'a> From<&'a mut Tx> for Target<'a> {
    fn from(tx: &'a mut Tx) -> Self {
        match tx {
            Tx::Postgres(tx) => Self::PgConnection(tx),
            Tx::Sqlite(tx, clock) => Self::SqliteConnection(tx, *clock),
        }
    }
}

/// 両方の DB の行から読める型。`#[derive(sqlx::FromRow)]` の構造体と組が当てはまる。
pub trait Record:
    for<'r> FromRow<'r, PgRow> + for<'r> FromRow<'r, SqliteRow> + Send + Unpin
{
}
impl<T> Record for T where
    T: for<'r> FromRow<'r, PgRow> + for<'r> FromRow<'r, SqliteRow> + Send + Unpin
{
}

pub struct Statement<'q> {
    sql: Cow<'q, str>,
    values: Vec<Value>,
    persistent: bool,
}

pub fn sql<'q>(sql: impl Into<Cow<'q, str>>) -> Statement<'q> {
    Statement {
        sql: sql.into(),
        values: Vec::new(),
        persistent: true,
    }
}

/// 1 列だけを返す文。
pub struct Scalar<'q>(Statement<'q>);

pub fn scalar<'q>(sql: impl Into<Cow<'q, str>>) -> Scalar<'q> {
    Scalar(self::sql(sql))
}

impl Scalar<'_> {
    pub fn bind(self, value: impl Into<Value>) -> Self {
        Self(self.0.bind(value))
    }

    pub async fn all<T>(self, target: impl Into<Target<'_>>) -> Result<Vec<T>>
    where
        (T,): Record,
    {
        let rows: Vec<(T,)> = self.0.all(target).await?;
        Ok(rows.into_iter().map(|(value,)| value).collect())
    }

    pub async fn optional<T>(self, target: impl Into<Target<'_>>) -> Result<Option<T>>
    where
        (T,): Record,
    {
        let row: Option<(T,)> = self.0.optional(target).await?;
        Ok(row.map(|(value,)| value))
    }

    pub async fn one<T>(self, target: impl Into<Target<'_>>) -> Result<T>
    where
        (T,): Record,
    {
        let (value,) = self.0.one(target).await?;
        Ok(value)
    }
}

macro_rules! fetch {
    ($self:ident, $target:ident, $method:ident) => {
        match $target.into() {
            Target::PgPool(to) => {
                sqlx::query_as_with(&$self.sql, pg_arguments($self.values)?)
                    .persistent($self.persistent)
                    .$method(to)
                    .await?
            }
            Target::PgConnection(to) => {
                sqlx::query_as_with(&$self.sql, pg_arguments($self.values)?)
                    .persistent($self.persistent)
                    .$method(to)
                    .await?
            }
            Target::SqlitePool(to, clock) => {
                let _hold = clock.hold();
                let (sql, args) = for_sqlite(&$self.sql, $self.values)?;
                sqlx::query_as_with(&sql, args).$method(to).await?
            }
            Target::SqliteConnection(to, clock) => {
                let _hold = clock.hold();
                let (sql, args) = for_sqlite(&$self.sql, $self.values)?;
                sqlx::query_as_with(&sql, args).$method(to).await?
            }
        }
    };
}

impl Statement<'_> {
    pub fn bind(mut self, value: impl Into<Value>) -> Self {
        self.values.push(value.into());
        self
    }

    /// PostgreSQL に、汎用の計画を使わせず毎回実際の値で計画させる。
    pub fn planned_each_time(mut self) -> Self {
        self.persistent = false;
        self
    }

    pub async fn all<T: Record>(self, target: impl Into<Target<'_>>) -> Result<Vec<T>> {
        Ok(fetch!(self, target, fetch_all))
    }

    pub async fn optional<T: Record>(self, target: impl Into<Target<'_>>) -> Result<Option<T>> {
        Ok(fetch!(self, target, fetch_optional))
    }

    pub async fn one<T: Record>(self, target: impl Into<Target<'_>>) -> Result<T> {
        Ok(fetch!(self, target, fetch_one))
    }

    /// 変わった行の数を返す。
    pub async fn execute(self, target: impl Into<Target<'_>>) -> Result<u64> {
        Ok(match target.into() {
            Target::PgPool(to) => sqlx::query_with(&self.sql, pg_arguments(self.values)?)
                .execute(to)
                .await?
                .rows_affected(),
            Target::PgConnection(to) => sqlx::query_with(&self.sql, pg_arguments(self.values)?)
                .execute(to)
                .await?
                .rows_affected(),
            Target::SqlitePool(to, clock) => {
                let _hold = clock.hold();
                let (sql, args) = for_sqlite(&self.sql, self.values)?;
                sqlx::query_with(&sql, args)
                    .execute(to)
                    .await?
                    .rows_affected()
            }
            Target::SqliteConnection(to, clock) => {
                let _hold = clock.hold();
                let (sql, args) = for_sqlite(&self.sql, self.values)?;
                sqlx::query_with(&sql, args)
                    .execute(to)
                    .await?
                    .rows_affected()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::to_sqlite;
    use crate::{NewPushSubscription, PushSubscriptionStore, StoragePool};
    use std::time::Duration;

    #[test]
    fn postgres_spellings_become_sqlite_ones() {
        for (postgres, sqlite) in [
            (
                "a = ANY($2) AND b=ANY($3::text[])",
                "a IN (SELECT value FROM json_each($2)) AND b IN (SELECT value FROM json_each($3))",
            ),
            ("$1::text IS NULL OR x=$1", "$1 IS NULL OR x=$1"),
            ("COALESCE(SUM(n), 0)::bigint", "COALESCE(SUM(n), 0)"),
            ("SET at=now(), b=NOW()", "SET at=$9, b=$9"),
            ("WHERE id=$1 FOR UPDATE", "WHERE id=$1 "),
            (
                r#"GREATEST(a,b), LEAST(a,b), strpos(a,b), a ILIKE b COLLATE "C""#,
                "MAX(a,b), MIN(a,b), instr(a,b), a LIKE b ",
            ),
            // 文字列の中と、扱わない形は変えない。
            (
                "x = 'now()::text ''= ANY($1)'",
                "x = 'now()::text ''= ANY($1)'",
            ),
            ("'admin' = ANY(owners)", "'admin' = ANY(owners)"),
        ] {
            assert_eq!(to_sqlite(postgres, 9), sqlite);
        }
    }

    /// 止めた時計の下でも、SQL の間に時計が進まない (進むと接続待ちがすぐ時間切れになる)。
    #[tokio::test(start_paused = true)]
    async fn a_paused_clock_stays_still_while_sql_runs() {
        let store = PushSubscriptionStore::new(StoragePool::memory());
        let begin = tokio::time::Instant::now();
        let timer = tokio::spawn(tokio::time::sleep(Duration::from_secs(5)));
        for n in 0..10 {
            store
                .register(NewPushSubscription {
                    id: n.to_string(),
                    endpoint: n.to_string(),
                    p256dh: String::new(),
                    auth: String::new(),
                    device: String::new(),
                })
                .await
                .unwrap()
                .unwrap();
        }
        assert_eq!(store.count().await.unwrap(), 10);
        assert!(!timer.is_finished());
        assert!(begin.elapsed() < Duration::from_secs(5));
    }
}
