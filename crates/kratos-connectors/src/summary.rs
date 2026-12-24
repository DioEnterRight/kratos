//! Short spoken summaries ("3 new mails. One from Amazon.").

/// "Amazon" from `"Amazon.in" <order-update@amazon.in>`, `Priya <p@x>`, `p@x.com`.
pub fn sender_name(from: &str) -> String {
    let from = from.trim();
    let display = match from.find('<') {
        Some(i) => from[..i].trim().trim_matches('"').trim(),
        None => "",
    };
    let name = if !display.is_empty() {
        display.to_string()
    } else {
        let addr = from.trim_matches(['<', '>']);
        let local = addr.split('@').next().unwrap_or(addr);
        let domain = addr.split('@').nth(1).unwrap_or("");
        // no-reply@amazon.in → Amazon; priya.k@gmail.com → priya.k
        if matches!(
            local.to_ascii_lowercase().as_str(),
            "no-reply" | "noreply" | "do-not-reply" | "donotreply" | "notifications" | "info" | "support"
        ) && !domain.is_empty()
        {
            // mail.amazon.co.uk → amazon; mail.com → mail, never the "com".
            let base = crate::apiconn::spec::site_base(domain);
            let below = domain.split('.').count().saturating_sub(base.split('.').count());
            let own = domain.split('.').nth(below).unwrap_or(domain);
            let org = domain.split('.').take(below).find(|p| !matches!(*p, "mail" | "email" | "e" | "m" | "news")).unwrap_or(own);
            capitalize(org)
        } else {
            local.to_string()
        }
    };
    // "Amazon.in" → "Amazon"
    let trimmed = name.trim_end_matches(".com").trim_end_matches(".in").trim_end_matches(".co");
    crate::safety::clip(trimmed, 32)
}

pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// "Amazon", "Amazon and Priya", "Amazon, Priya and 2 others".
pub fn join_names(names: &[String]) -> String {
    let mut uniq: Vec<&String> = Vec::new();
    for n in names {
        if !uniq.iter().any(|u| u.eq_ignore_ascii_case(n)) {
            uniq.push(n);
        }
    }
    match uniq.len() {
        0 => String::new(),
        1 => uniq[0].clone(),
        2 => format!("{} and {}", uniq[0], uniq[1]),
        3 => format!("{}, {} and {}", uniq[0], uniq[1], uniq[2]),
        n => format!("{}, {} and {} others", uniq[0], uniq[1], n - 2),
    }
}

/// "1 new mail" / "3 new mails".
pub fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn senders_shorten_to_spoken_names() {
        assert_eq!(sender_name("\"Amazon.in\" <order-update@amazon.in>"), "Amazon");
        assert_eq!(sender_name("Priya Sharma <priya@example.com>"), "Priya Sharma");
        assert_eq!(sender_name("no-reply@accounts.google.com"), "Accounts");
        assert_eq!(sender_name("noreply@github.com"), "Github");
        assert_eq!(sender_name("dev.k@gmail.com"), "dev.k");
        assert_eq!(sender_name("noreply@mail.com"), "Mail");
        assert_eq!(sender_name("info@email.com"), "Email");
        assert_eq!(sender_name("no-reply@mail.amazon.co.uk"), "Amazon");
        assert_eq!(sender_name("info@localhost"), "Localhost");
        assert_eq!(join_names(&["A".into(), "a".into(), "B".into()]), "A and B");
        assert_eq!(join_names(&["A".into(), "B".into(), "C".into(), "D".into()]), "A, B and 2 others");
        assert_eq!(count(1, "mail", "mails"), "1 mail");
        assert_eq!(count(0, "mail", "mails"), "0 mails");
    }
}
