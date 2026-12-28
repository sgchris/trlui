//! Texts about a run.

use std::time::Duration;

use trlui_db::model::{Outcome, Rest, ResultSet, RunReport};

pub const BETWEEN_TWO: &str =
    "The caret is between two queries. Move it into the one you want to run.";
pub const NO_QUERY: &str = "No query at the caret.";
pub const DEFINITION: &str = "This line defines a variable. Move the caret into a query.";

/// "42 ms", "3.2 s", "2m 05s".
pub fn elapsed_text(d: Duration) -> String {
    let secs = d.as_secs();
    if d.as_millis() < 1_000 {
        format!("{} ms", d.as_millis())
    } else if secs < 60 {
        format!("{:.1} s", d.as_secs_f64())
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

/// `8120` as "8,120".
pub(super) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn counted(n: u64, noun: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {noun}{s}", grouped(n))
}

/// The line of the results bar (database spec §6.7).
pub fn outcome_text(r: &RunReport) -> String {
    let time = elapsed_text(r.elapsed);
    match &r.outcome {
        Outcome::Rows(set) => rows_text(set, &time),
        Outcome::Affected(n) => format!("{} affected · {time}", counted(*n, "row")),
        Outcome::Done => format!("Done · {time}"),
    }
}

fn rows_text(set: &ResultSet, time: &str) -> String {
    let shown = set.rows.len() as u64;
    let mut text = match &set.rest {
        Rest::None if shown == 0 => format!("No rows · {time}"),
        Rest::None => format!("{} · {time}", counted(shown, "row")),
        Rest::More => format!("First {} · {time}", counted(shown, "row")),
        Rest::Spooled { total, .. } | Rest::Lost { total, .. } => format!(
            "First {} of {} rows · {time}",
            grouped(shown),
            grouped(*total)
        ),
    };
    if let Rest::Lost { reason, .. } = &set.rest {
        text.push_str(&format!(" · {reason}"));
    }
    if set.size_limited {
        text.push_str(" · Cut to keep memory under 200 MB");
    }
    text
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use trlui_db::model::{Cell, Outcome, Rest, ResultSet, RunReport, TxState};

    use super::*;

    fn report(outcome: Outcome, ms: u64) -> RunReport {
        RunReport {
            outcome,
            elapsed: Duration::from_millis(ms),
            tx: TxState::None,
            changes_schema: false,
        }
    }

    fn rows(n: usize, rest: Rest) -> Outcome {
        Outcome::Rows(ResultSet {
            columns: vec![],
            rows: vec![vec![Cell::Null]; n],
            rest,
            size_limited: false,
            sql: String::new(),
            replayable: true,
        })
    }

    #[test]
    fn elapsed_texts() {
        let text = |ms| elapsed_text(Duration::from_millis(ms));
        assert_eq!(text(42), "42 ms");
        assert_eq!(text(3_200), "3.2 s");
        assert_eq!(text(125_000), "2m 05s");
    }

    #[test]
    fn outcome_texts() {
        let text = |o, ms| outcome_text(&report(o, ms));
        assert_eq!(text(rows(42, Rest::None), 12), "42 rows · 12 ms");
        assert_eq!(text(rows(1, Rest::None), 12), "1 row · 12 ms");
        assert_eq!(text(rows(500, Rest::More), 42), "First 500 rows · 42 ms");
        let lost = Rest::Lost {
            total: 8_120,
            reason: "Disk full".into(),
        };
        assert_eq!(
            text(rows(500, lost), 42),
            "First 500 of 8,120 rows · 42 ms · Disk full"
        );
        assert_eq!(text(rows(0, Rest::None), 3), "No rows · 3 ms");
        assert_eq!(text(Outcome::Affected(3), 12), "3 rows affected · 12 ms");
        assert_eq!(text(Outcome::Affected(1), 12), "1 row affected · 12 ms");
        assert_eq!(text(Outcome::Done, 5), "Done · 5 ms");
    }
}
