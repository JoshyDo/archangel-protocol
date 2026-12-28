//! Codex gets just these stdio MCP tools. All paths start at the private checkout.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
};

fn tools(write: bool) -> Value {
    let text = json!({"type":"string"});
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "name":name,"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}
        })
    };
    let mut list = vec![
        tool(
            "list",
            "List a directory under src. Use '.' for its root.",
            json!({"path":text}),
            &["path"],
        ),
        tool(
            "read",
            "Read a UTF-8 range under src. Offset and length in characters. Use find to center the range on a literal symbol after offset.",
            json!({"path":text,"offset":{"type":"integer","minimum":0},"length":{"type":"integer","minimum":1,"maximum":32000},"find":text}),
            &["path"],
        ),
    ];
    if write {
        list.push(tool(
            "edit",
            "Replace a unique exact string. For a new file use before=''. Paths relative to src.",
            json!({"path":text,"before":text,"after":text}),
            &["path", "before", "after"],
        ));
    }
    json!({"tools":list})
}
fn local(root: &Path, name: &str) -> Result<PathBuf> {
    let mut p = root.to_owned();
    ensure!(p.is_dir() && !p.is_symlink(), "Missing workspace");
    for part in name.strip_prefix("./src/").unwrap_or(name).split('/') {
        if part == "." {
            continue;
        }
        ensure!(
            !part.is_empty()
                && !part.contains(['\\', ':', '\0'])
                && !part.ends_with(['.', ' '])
                && !part.eq_ignore_ascii_case(".git"),
            "Invalid path"
        );
        p.push(part);
        ensure!(!p.is_symlink(), "No symlinks");
    }
    Ok(p)
}
fn file_tool(root: &Path, write: bool, params: &Value) -> Result<String> {
    let args = &params["arguments"];
    let arg = |k: &str| args[k].as_str().context("Expected text argument");
    let file = local(root, arg("path")?)?;
    match params["name"].as_str() {
        Some("list") => {
            let mut names = fs::read_dir(file)?
                .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
                .collect::<io::Result<Vec<_>>>()?;
            names.sort();
            Ok(names.join("\n"))
        }
        Some("read") => {
            let num = |key: &str, default: usize| match args.get(key) {
                None => Ok(default),
                Some(v) => v
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .context("Invalid range"),
            };
            let len = num("length", 32000)?;
            ensure!((1..=32000).contains(&len), "Invalid range");
            let mut start = num("offset", 0)?;
            let s = fs::read_to_string(file)?;
            if let Some(find) = args["find"].as_str().filter(|s| !s.is_empty()) {
                let offset = s.char_indices().nth(start).context("No match")?.0;
                let hit = offset + s[offset..].find(find).context("No match")?;
                start = s[..hit].chars().count().saturating_sub(len / 2);
            }
            Ok(s.chars().skip(start).take(len).collect())
        }
        Some("edit") if write => {
            let (before, after) = (arg("before")?, arg("after")?);
            let old = if before.is_empty() {
                String::new()
            } else {
                fs::read_to_string(&file)?
            };
            ensure!(
                before.is_empty() || old.matches(before).count() == 1,
                "Expected one exact match"
            );
            let next = old.replacen(before, after, 1);
            ensure!(
                next.len() <= 8_000_000.min(old.len() + 400_000),
                "File too large"
            );
            fs::create_dir_all(file.parent().context("Invalid path")?)?;
            fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .create_new(before.is_empty())
                .open(file)?
                .write_all(next.as_bytes())?;
            Ok("OK".into())
        }
        _ => bail!("Not permitted"),
    }
}
fn reply(root: &Path, write: bool, req: &Value) -> Value {
    let params = &req["params"];
    match req["method"].as_str() {
        Some("initialize") => {
            json!({"protocolVersion":params["protocolVersion"],"capabilities":{"tools":{}},"serverInfo":{"name":"taktgeber","version":"3"}})
        }
        Some("tools/list") => tools(write),
        Some("tools/call") => {
            let result = file_tool(root, write, params);
            json!({"isError":result.is_err(),"content":[{"type":"text","text":result.unwrap_or_else(|e|e.to_string())}]})
        }
        _ => json!({}),
    }
}
pub fn serve(write: bool) -> Result<()> {
    let root = std::env::current_dir()?.join("src");
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let req: Value = serde_json::from_str(&line?)?;
        if let Some(id) = req.get("id") {
            writeln!(
                out,
                "{}",
                json!({"jsonrpc":"2.0","id":id,"result":reply(&root,write,&req)})
            )?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_file_access() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let edit = |p: &str, b: &str, a: &str| json!({"name":"edit","arguments":{"path":p,"before":b,"after":a}});
        for path in [
            "../secret",
            "x/../../a",
            ".GIT/index",
            "C:/secret",
            "./src/../file",
            "dir\\bad",
        ] {
            assert!(file_tool(root, true, &edit(path, "", "oops")).is_err());
        }
        let create = edit("./src/s/a", "", "Ätzend! ä ä");
        assert!(file_tool(root, false, &create).is_err());
        file_tool(root, true, &create)?;
        assert!(file_tool(root, true, &create).is_err());
        assert!(file_tool(root, true, &edit("s/a", "ä", "b")).is_err());
        file_tool(root, true, &edit("s/a", "Ätzend", "Okay"))?;
        assert_eq!(
            file_tool(
                root,
                false,
                &json!({"name":"read","arguments":{"path":"s/a","offset":6,"length":3}})
            )?,
            "ä ä"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(d.path(), root.join("link"))?;
            assert!(file_tool(root, true, &edit("link/foo", "", "new")).is_err());
        }
        Ok(())
    }
}
