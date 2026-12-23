//! Only the bound app's named plans go to the verified brain, which validates each step.
use serde_json::{Value, json};
use std::path::PathBuf;

fn path() -> Result<PathBuf, String> {
    Ok(crate::consent::default_path()
        .ok_or("No settings folder")?
        .with_file_name("windows-routines.json"))
}

fn all() -> Result<Vec<Value>, String> {
    match std::fs::read(path()?) {
        Ok(data) => serde_json::from_slice(&data).map_err(|_| "Cannot read saved routines".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn load(app: &str) -> Result<Vec<Value>, String> {
    Ok(all()?.into_iter().filter(|r| r["plan"]["target"] == app).collect())
}

pub fn names(rows: &[Value]) -> String {
    rows.iter()
        .filter_map(|r| r["name"].as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn entry(app: &str, name: &str, plan: &Value, rows: &[Value]) -> Result<Value, String> {
    if plan["target"] != app
        || rows.len() >= 32
        || name.is_empty()
        || name.len() > 80
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ')
        || name.contains("  ")
        || rows
            .iter()
            .any(|r| r["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))
    {
        return Err("Choose a unique short name with letters, digits and spaces (32 per app)".into());
    }
    Ok(json!({"name": name, "plan": plan}))
}

pub fn save(app: &str, name: &str, plan: &Value, rows: &mut Vec<Value>) -> Result<(), String> {
    let row = entry(app, name, plan, rows)?;
    let mut catalog = all()?;
    catalog.push(row.clone());
    let file = path()?;
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(&catalog).map_err(|e| e.to_string())?)
        .and_then(|_| std::fs::rename(tmp, file))
        .map_err(|e| e.to_string())?;
    rows.push(row);
    Ok(())
}

#[test]
fn reject_mismatched_and_duplicate_routines() {
    let plan = json!({"target": "editor"});
    let row = entry("editor", "Draft", &plan, &[]).unwrap();
    assert!(entry("browser", "Draft", &plan, &[]).is_err());
    assert!(entry("editor", "draft", &plan, &[row]).is_err());
}
