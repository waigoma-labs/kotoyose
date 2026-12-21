#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database operation failed{}", database_detail(.0))]
    Database(#[from] sqlx::Error),
    #[error("file operation failed")]
    Io(#[from] std::io::Error),
    #[error("invalid JSON")]
    Json(#[from] serde_json::Error),
    #[error("SQLite operation failed")]
    Sqlite(#[from] rusqlite::Error),
    #[error("cryptographic operation failed")]
    Crypto,
    #[error("invalid storage input: {0}")]
    Invalid(&'static str),
    #[error("storage lock poisoned")]
    Lock,
}
pub type Result<T> = std::result::Result<T, StorageError>;

/// DB エラーのメッセージの長さの上限 (文字数)。
const MESSAGE_MAX_CHARS: usize = 200;

/// ログに添える DB エラーの手がかり。SQLSTATE・制約・テーブル・短くしたメッセージだけを出す。
///
/// 書こうとした値 (本文や秘密) は出さない。PostgreSQL の `DETAIL` (`Key (x)=(value) ...`) は
/// sqlx が別に持つので使わない。SQLSTATE が 22 (data exception) のときは、メッセージに入力値が入る
/// (`invalid input syntax for type integer: "..."`) ので、メッセージも出さずコードと表の名前だけにする。
/// 接続エラーは URL や資格情報を含みうるので、種類だけを出す。
fn database_detail(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(db) => {
            let mut parts = Vec::new();
            if let Some(code) = db.code() {
                parts.push(format!("sqlstate={code}"));
            }
            if let Some(constraint) = db.constraint() {
                parts.push(format!("constraint={constraint}"));
            }
            if let Some(table) = db.table() {
                parts.push(format!("table={table}"));
            }
            let value_may_leak = db.code().is_none_or(|code| code.starts_with("22"));
            if value_may_leak {
                return format!(" [{}]", parts.join(" "));
            }
            let message: String = db
                .message()
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(MESSAGE_MAX_CHARS)
                .collect();
            format!(" [{}]: {message}", parts.join(" "))
        }
        sqlx::Error::PoolTimedOut => " (pool timed out)".into(),
        sqlx::Error::PoolClosed => " (pool closed)".into(),
        sqlx::Error::RowNotFound => " (row not found)".into(),
        sqlx::Error::Io(_) => " (I/O error)".into(),
        sqlx::Error::Tls(_) => " (TLS error)".into(),
        sqlx::Error::Protocol(_) => " (protocol error)".into(),
        sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_) => " (decode error)".into(),
        sqlx::Error::Encode(_) => " (encode error)".into(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    #[test]
    fn non_database_errors_name_only_the_kind() {
        let error = StorageError::from(sqlx::Error::PoolTimedOut);
        assert_eq!(
            error.to_string(),
            "database operation failed (pool timed out)"
        );
    }

    /// `sqlx::Error::Database` に入れる偽の DB エラー。
    #[derive(Debug)]
    struct Fake {
        code: Option<&'static str>,
        message: &'static str,
        table: Option<&'static str>,
    }

    impl std::fmt::Display for Fake {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.message)
        }
    }

    impl std::error::Error for Fake {}

    impl sqlx::error::DatabaseError for Fake {
        fn message(&self) -> &str {
            self.message
        }
        fn code(&self) -> Option<Cow<'_, str>> {
            self.code.map(Cow::Borrowed)
        }
        fn table(&self) -> Option<&str> {
            self.table
        }
        fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    fn shown(code: Option<&'static str>, message: &'static str) -> String {
        StorageError::from(sqlx::Error::Database(Box::new(Fake {
            code,
            message,
            table: Some("interactions"),
        })))
        .to_string()
    }

    #[test]
    fn data_exception_errors_show_the_code_and_table_but_not_the_message() {
        for code in ["22P05", "22021", "22P02"] {
            let text = shown(
                Some(code),
                "invalid input syntax for type integer: \"secret-body\"",
            );
            assert_eq!(
                text,
                format!("database operation failed [sqlstate={code} table=interactions]")
            );
        }
        // コードが分からないときも、値が入っているかもしれないので出さない。
        assert!(!shown(None, "secret-body").contains("secret-body"));
    }

    #[test]
    fn other_errors_show_a_short_single_line_message() {
        let text = shown(
            Some("23505"),
            "duplicate key value violates unique constraint",
        );
        assert_eq!(
            text,
            "database operation failed [sqlstate=23505 table=interactions]: duplicate key value violates unique constraint"
        );
        let long = shown(Some("XX000"), "line one\nline two");
        assert!(!long.contains('\n'));
    }
}
