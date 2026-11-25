//! Virtual desktop naming: "<project>" or "<project>: <session>".

pub fn desktop_name(project: &str, session: Option<&str>) -> String {
    let project = project.trim();
    match session.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => format!("{project}: {s}"),
        None => project.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_only() {
        assert_eq!(desktop_name("xyz", None), "xyz");
    }

    #[test]
    fn project_and_session() {
        assert_eq!(desktop_name("xyz", Some("project-9x")), "xyz: project-9x");
    }

    #[test]
    fn trims_and_blank_session_is_none() {
        assert_eq!(desktop_name(" xyz ", Some("  ")), "xyz");
    }
}
