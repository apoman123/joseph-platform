// SPDX-License-Identifier: MIT
//! Reading migration files: statement splitting, checksums and the
//! baseline's table columns. The Python twin applies the same rules.

use sha2::{Digest, Sha256};

/// First words of table-level constraint lines, which are not columns.
const CONSTRAINT_WORDS: [&str; 5] = ["PRIMARY", "UNIQUE", "CONSTRAINT", "FOREIGN", "CHECK"];

/// Returns `sql` with Windows line endings turned into `\n`.
fn normalized(sql: &str) -> String {
    sql.replace("\r\n", "\n")
}

/// Returns the SHA-256 checksum of the migration file text `sql` as 64
/// lowercase hex digits. Line endings are normalized to `\n` first, so a
/// checkout with Windows line endings has the same checksum.
pub fn checksum(sql: &str) -> String {
    let digest = Sha256::digest(normalized(sql).as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Splits the migration file text `sql` into statements.
///
/// Lines whose first non-blank characters are `--` are comments and are
/// dropped. A statement ends at a line whose last non-blank character is
/// `;`; a semicolon inside a line (a trigger or function body) does not end
/// it. The returned statements have no trailing semicolon.
///
/// # Errors
///
/// A message when text follows the last statement without a semicolon.
pub fn split_statements(sql: &str) -> Result<Vec<String>, String> {
    let mut statements = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let text = normalized(sql);
    for line in text.split('\n') {
        if line.trim_start().starts_with("--") {
            continue;
        }
        let end = line.trim_end();
        if let Some(head) = end.strip_suffix(';') {
            current.push(head);
            let statement = current.join("\n").trim().to_owned();
            if !statement.is_empty() {
                statements.push(statement);
            }
            current.clear();
        } else {
            current.push(line);
        }
    }
    if current.join("\n").trim().is_empty() {
        Ok(statements)
    } else {
        Err("the last statement does not end with a semicolon at the end of a line".to_owned())
    }
}

/// Returns each `CREATE TABLE` of the baseline file text `sql` with its
/// column names, in file order.
///
/// The baseline writes one column or table constraint per line, as
/// SQLAlchemy prints DDL; lines starting with `PRIMARY`, `UNIQUE`,
/// `CONSTRAINT`, `FOREIGN` or `CHECK` are constraints.
///
/// # Errors
///
/// A message when the file does not split into statements or a table has
/// no name.
pub fn baseline_tables(sql: &str) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut tables = Vec::new();
    for statement in split_statements(sql)? {
        let mut lines = statement.lines();
        let header = lines.next().unwrap_or_default().trim();
        let Some(rest) = strip_prefix_ignore_case(header, "CREATE TABLE ") else {
            continue;
        };
        let rest = strip_prefix_ignore_case(rest.trim_start(), "IF NOT EXISTS ").unwrap_or(rest);
        let name: String = rest
            .trim_start()
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != '(')
            .collect();
        if name.is_empty() {
            return Err(format!("a CREATE TABLE has no table name: {header}"));
        }
        let mut columns = Vec::new();
        for line in lines {
            let line = line.trim().trim_end_matches(',');
            if line.starts_with(')') {
                break;
            }
            let Some(word) = line.split_whitespace().next() else {
                continue;
            };
            if CONSTRAINT_WORDS.contains(&word.to_ascii_uppercase().as_str()) {
                continue;
            }
            columns.push(word.to_owned());
        }
        tables.push((name, columns));
    }
    Ok(tables)
}

/// Returns `text` without `prefix`, compared without regard to ASCII case.
fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks comments, mid-line semicolons and the missing final semicolon.
    #[test]
    fn splits_statements_at_line_end_semicolons() {
        let sql = "-- header\nCREATE TABLE a (\n\tid INTEGER\n);\n\n\
                   CREATE TRIGGER t BEFORE UPDATE ON a\n    \
                   BEGIN SELECT RAISE(ABORT, 'no'); END;\r\n  -- note\n;\n";
        assert_eq!(
            split_statements(sql).unwrap(),
            [
                "CREATE TABLE a (\n\tid INTEGER\n)",
                "CREATE TRIGGER t BEFORE UPDATE ON a\n    BEGIN SELECT RAISE(ABORT, 'no'); END",
            ]
        );
        assert!(split_statements("SELECT 1").is_err());
        assert!(split_statements("-- only a comment\n").unwrap().is_empty());
    }

    /// Checks that the checksum ignores Windows line endings only.
    #[test]
    fn checksums_normalize_line_endings() {
        assert_eq!(checksum("a;\r\nb;\n"), checksum("a;\nb;\n"));
        assert_ne!(checksum("a;\n"), checksum("a; \n"));
        assert_eq!(
            checksum(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    /// Checks that constraint lines are not columns.
    #[test]
    fn lists_baseline_columns() {
        let sql = "CREATE TABLE IF NOT EXISTS orders (\n\tid VARCHAR(64) NOT NULL,\n\t\
                   version INTEGER NOT NULL,\n\tPRIMARY KEY (id),\n\t\
                   CONSTRAINT uq UNIQUE (version),\n\tUNIQUE (id)\n);\n\
                   CREATE INDEX IF NOT EXISTS ix ON orders (version);\n\
                   create table plain(\n\tx TEXT\n);\n";
        assert_eq!(
            baseline_tables(sql).unwrap(),
            [
                (
                    "orders".to_owned(),
                    vec!["id".to_owned(), "version".to_owned()]
                ),
                ("plain".to_owned(), vec!["x".to_owned()]),
            ]
        );
    }
}
