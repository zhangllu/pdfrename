//! pdfrename —— 按文章标题给 PDF 重命名
//!
//! 标题来源按可靠性从高到低依次尝试：
//! 1. 首页文本里的 DOI → Crossref 查官方标题
//! 2. PDF 内嵌元数据（Title）
//! 3. 首页版式（pdftohtml 的字号 / 加粗）找标题行
//! 4. 首页文本启发式（扫描件 / ERIC 报告这类全大写标题）
//! 5. 42md 兜底（本机装了 42md 时）

use clap::Parser;
use regex::Regex;
use serde::Serialize;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Parser, Debug)]
#[command(
    name = "pdfrename",
    version,
    about = "按文章标题给 PDF 重命名（本地 CLI）",
    long_about = "读取 PDF 的标题（DOI/Crossref、内嵌元数据、首页版式、首页文本、42md 兜底），\n把文件重命名为「文章标题.pdf」。默认直接改名，加 --dry-run 只预览。"
)]
struct Cli {
    /// PDF 文件或文件夹（不写则处理当前目录）
    paths: Vec<PathBuf>,

    /// 只预览，不改名
    #[arg(short = 'n', long)]
    dry_run: bool,

    /// 递归处理子文件夹
    #[arg(short = 'r', long)]
    recursive: bool,

    /// 不联网（跳过 Crossref DOI 查询）
    #[arg(long)]
    offline: bool,

    /// 不使用 42md 兜底
    #[arg(long)]
    no_42md: bool,

    /// 以 JSON 输出结果
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Serialize)]
struct Outcome {
    input: String,
    new_name: Option<String>,
    title: Option<String>,
    /// crossref / metadata / layout / text / 42md / none
    source: String,
    /// 附加说明，例如命中的 DOI
    detail: String,
    /// renamed / would_rename / unchanged / skipped / error
    status: String,
}

fn main() {
    let cli = Cli::parse();

    let inputs: Vec<PathBuf> = if cli.paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        cli.paths.clone()
    };

    let mut files: Vec<PathBuf> = Vec::new();
    for p in &inputs {
        if p.is_dir() {
            collect_pdfs(p, cli.recursive, &mut files);
        } else if p.is_file() {
            if is_pdf(p) {
                files.push(p.clone());
            } else if !cli.json {
                eprintln!("跳过（不是 PDF）：{}", p.display());
            }
        } else {
            eprintln!("路径不存在：{}", p.display());
        }
    }
    files.sort();
    files.dedup();

    if files.is_empty() {
        if cli.json {
            println!("[]");
        } else {
            println!("没有找到 PDF 文件");
        }
        return;
    }

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(8))
        .build();
    let net_dead = Cell::new(false);

    let mut outcomes: Vec<Outcome> = Vec::new();
    let mut n_renamed = 0usize;
    let mut n_unchanged = 0usize;
    let mut n_skipped = 0usize;
    let mut n_error = 0usize;

    if !cli.json {
        if cli.dry_run {
            println!("预览模式（不改动文件），共 {} 个 PDF\n", files.len());
        } else {
            println!("共 {} 个 PDF\n", files.len());
        }
    }

    for path in &files {
        let outcome = process_file(path, &cli, &agent, &net_dead);
        match outcome.status.as_str() {
            "renamed" | "would_rename" => n_renamed += 1,
            "unchanged" => n_unchanged += 1,
            "skipped" => n_skipped += 1,
            _ => n_error += 1,
        }
        if !cli.json {
            print_outcome(&outcome, cli.dry_run);
        }
        outcomes.push(outcome);
    }

    if cli.json {
        println!("{}", serde_json::to_string_pretty(&outcomes).unwrap());
    } else {
        println!();
        let verb = if cli.dry_run { "待重命名" } else { "已重命名" };
        println!(
            "完成：{} {} 个，未改动 {} 个，跳过 {} 个，失败 {} 个",
            verb, n_renamed, n_unchanged, n_skipped, n_error
        );
        if cli.dry_run && n_renamed > 0 {
            println!("确认无误后去掉 --dry-run 再运行一次即可改名");
        }
    }

    if n_error > 0 {
        std::process::exit(1);
    }
}

fn print_outcome(o: &Outcome, dry_run: bool) {
    let src = if o.detail.is_empty() {
        o.source.clone()
    } else {
        format!("{} · {}", o.source, o.detail)
    };
    match o.status.as_str() {
        "renamed" => {
            println!("  {}", o.input);
            println!("    → {}", o.new_name.as_deref().unwrap_or(""));
            println!("      [{}]", src);
        }
        "would_rename" if dry_run => {
            println!("  {}", o.input);
            println!("    → {}", o.new_name.as_deref().unwrap_or(""));
            println!("      [{}]", src);
        }
        "unchanged" => {
            println!("  {}（文件名已与标题一致，跳过）", o.input);
        }
        _ => {
            println!("  {}（{}）", o.input, o.detail);
        }
    }
}

fn collect_pdfs(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            if recursive {
                collect_pdfs(&p, true, out);
            }
        } else if is_pdf(&p) {
            out.push(p);
        }
    }
}

fn is_pdf(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("pdf"))
        .unwrap_or(false)
}

fn process_file(path: &Path, cli: &Cli, agent: &ureq::Agent, net_dead: &Cell<bool>) -> Outcome {
    let old_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();

    let (title, source, detail) = resolve_title(path, cli, agent, net_dead);

    let Some(title) = title else {
        return Outcome {
            input: old_name,
            new_name: None,
            title: None,
            source: "none".into(),
            detail: "未能识别标题，保持原名".into(),
            status: "skipped".into(),
        };
    };

    let stem = sanitize_stem(&title);
    if stem.is_empty() {
        return Outcome {
            input: old_name,
            new_name: None,
            title: Some(title),
            source: source.into(),
            detail: "标题清理后为空，保持原名".into(),
            status: "skipped".into(),
        };
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("pdf")
        .to_string();
    let desired = format!("{}.{}", stem, ext);

    // 「标题名.pdf」「标题名 (2).pdf」都算已经命名好，重复运行不会越改越乱
    let old_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if desired == old_name || is_same_or_numbered(old_stem, &stem) {
        return Outcome {
            input: old_name,
            new_name: Some(desired),
            title: Some(title),
            source: source.into(),
            detail,
            status: "unchanged".into(),
        };
    }

    // 目标已存在时加序号，绝不覆盖
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut final_name = desired.clone();
    let mut n = 2usize;
    while dir.join(&final_name).exists() {
        final_name = format!("{} ({}).{}", stem, n, ext);
        n += 1;
    }

    if cli.dry_run {
        return Outcome {
            input: old_name,
            new_name: Some(final_name),
            title: Some(title),
            source: source.into(),
            detail,
            status: "would_rename".into(),
        };
    }

    let target = dir.join(&final_name);
    match fs::rename(path, &target) {
        Ok(_) => Outcome {
            input: old_name,
            new_name: Some(final_name),
            title: Some(title),
            source: source.into(),
            detail,
            status: "renamed".into(),
        },
        Err(e) => Outcome {
            input: old_name,
            new_name: Some(final_name),
            title: Some(title),
            source: source.into(),
            detail: format!("改名失败：{}", e),
            status: "error".into(),
        },
    }
}

/// 按优先级解析标题，返回 (标题, 来源, 说明)
fn resolve_title(
    path: &Path,
    cli: &Cli,
    agent: &ureq::Agent,
    net_dead: &Cell<bool>,
) -> (Option<String>, &'static str, String) {
    let page_text = first_page_text(path);

    // 1. DOI → Crossref
    if !cli.offline && !net_dead.get() {
        let from_page = page_text.as_deref().and_then(extract_doi);
        let from_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(extract_doi);
        if let Some(doi) = from_page.or(from_name) {
            match crossref_title(agent, &doi) {
                Ok(Some(t)) => return (Some(t), "crossref", format!("DOI {}", doi)),
                Ok(None) => {}
                Err(()) => net_dead.set(true),
            }
        }
    }

    // 2. PDF 内嵌元数据
    if let Some(t) = pdfinfo_title(path) {
        return (Some(t), "metadata", String::new());
    }

    // 3. 首页版式（字号 / 加粗）
    if let Some(t) = layout_title(path) {
        return (Some(t), "layout", String::new());
    }

    // 4. 首页文本启发式
    if let Some(text) = page_text.as_deref() {
        if let Some(t) = text_heuristic_title(text) {
            return (Some(t), "text", String::new());
        }
    }

    // 5. 42md 兜底
    if !cli.no_42md {
        if let Some(t) = title_from_42md(path) {
            return (Some(t), "42md", String::new());
        }
    }

    (None, "none", "未能识别标题，保持原名".into())
}

// ---------- 外部工具 ----------

fn run_stdout(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn first_page_text(path: &Path) -> Option<String> {
    let p = path_arg(path);
    run_stdout(
        "pdftotext",
        &["-f", "1", "-l", "1", "-layout", "-enc", "UTF-8", &p, "-"],
    )
}

fn pdfinfo_title(path: &Path) -> Option<String> {
    let p = path_arg(path);
    let text = run_stdout("pdfinfo", &["-enc", "UTF-8", &p])?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Title:") {
            let t = rest.trim();
            if !t.is_empty() {
                return normalize_title(t);
            }
        }
    }
    None
}

/// DOI → Crossref 官方标题。Err(()) 表示网络层面失败（可停止后续联网查询）。
fn crossref_title(agent: &ureq::Agent, doi: &str) -> Result<Option<String>, ()> {
    let url = format!("https://api.crossref.org/works/{}", doi);
    let resp = match agent
        .get(&url)
        .set("User-Agent", "pdfrename/0.1 (local cli)")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(_, _)) => return Ok(None), // 404 等：Crossref 没收录
        Err(_) => return Err(()),
    };
    let body = resp.into_string().map_err(|_| ())?;
    let v: serde_json::Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let title = v
        .get("message")
        .and_then(|m| m.get("title"))
        .and_then(|t| t.as_array())
        .and_then(|a| a.first())
        .and_then(|s| s.as_str());
    Ok(title.and_then(|t| normalize_title(&strip_markup(t))))
}

// ---------- 首页版式（字号 / 加粗） ----------

#[derive(Clone, Copy)]
struct FontSpec {
    size: f64,
    bold: bool,
}

struct TextItem {
    top: i32,
    left: i32,
    height: i32,
    score: f64,
    text: String,
}

struct Line {
    top: i32,
    height: i32,
    score: f64,
    text: String,
}

fn layout_title(path: &Path) -> Option<String> {
    let p = path_arg(path);
    let xml = run_stdout(
        "pdftohtml",
        &["-xml", "-f", "1", "-l", "1", "-i", "-stdout", &p],
    )?;
    if !xml.contains("<text") {
        return None;
    }

    let fs_re = Regex::new(r#"<fontspec id="(\d+)" size="([0-9.]+)" family="([^"]*)""#).unwrap();
    let mut fonts: HashMap<String, FontSpec> = HashMap::new();
    for cap in fs_re.captures_iter(&xml) {
        let id = cap[1].to_string();
        let size: f64 = cap[2].parse().unwrap_or(10.0);
        let fam = cap[3].to_lowercase();
        let bold = fam.contains("bold") || fam.contains("black") || fam.contains("heavy");
        fonts.insert(id, FontSpec { size, bold });
    }

    let text_re = Regex::new(
        r#"(?s)<text top="(-?\d+)" left="(-?\d+)" width="(\d+)" height="(\d+)" font="(\d+)">(.*?)</text>"#,
    )
    .unwrap();

    let mut items: Vec<TextItem> = Vec::new();
    for cap in text_re.captures_iter(&xml) {
        let (Ok(top), Ok(left), Ok(height)) = (
            cap[1].parse::<i32>(),
            cap[2].parse::<i32>(),
            cap[4].parse::<i32>(),
        ) else {
            continue;
        };
        let content = tidy_text(&decode_entities(&strip_tags(&cap[6])));
        if content.is_empty() {
            continue;
        }
        let f = fonts.get(&cap[5]).copied().unwrap_or(FontSpec {
            size: 10.0,
            bold: false,
        });
        let score = f.size + if f.bold { 1.5 } else { 0.0 };
        items.push(TextItem {
            top,
            left,
            height: height.max(8),
            score,
            text: content,
        });
    }
    if items.is_empty() {
        return None;
    }

    // 按 top 聚成行
    items.sort_by_key(|i| (i.top, i.left));
    let mut lines: Vec<Line> = Vec::new();
    let mut group: Vec<&TextItem> = Vec::new();
    let mut group_top = items[0].top;
    let flush = |group: &mut Vec<&TextItem>, lines: &mut Vec<Line>| {
        if group.is_empty() {
            return;
        }
        group.sort_by_key(|i| i.left);
        let text = tidy_text(
            &group
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        );
        if text.is_empty() {
            return;
        }
        let score = group
            .iter()
            .map(|i| i.score)
            .fold(f64::MIN, f64::max);
        let height = group.iter().map(|i| i.height).max().unwrap_or(8);
        let top = group.iter().map(|i| i.top).min().unwrap_or(0);
        lines.push(Line {
            top,
            height,
            score,
            text,
        });
    };
    for it in &items {
        if (it.top - group_top).abs() <= 4 {
            group.push(it);
        } else {
            flush(&mut group, &mut lines);
            group.clear();
            group_top = it.top;
            group.push(it);
        }
    }
    flush(&mut group, &mut lines);

    // 正文字号：按字符数加权的分数中位数
    let total_chars: usize = lines.iter().map(|l| l.text.chars().count()).sum();
    if total_chars == 0 {
        return None;
    }
    let mut by_score: Vec<&Line> = lines.iter().collect();
    by_score.sort_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal));
    let mut acc = 0usize;
    let mut body_score = by_score.last().map(|l| l.score).unwrap_or(10.0);
    for l in &by_score {
        acc += l.text.chars().count();
        if acc * 2 >= total_chars {
            body_score = l.score;
            break;
        }
    }

    // 候选行：比正文更大或加粗，且不是期刊页眉 / 版权之类的噪声
    let mut candidates: Vec<&Line> = lines
        .iter()
        .filter(|l| l.score > body_score + 0.4)
        .filter(|l| !is_boilerplate(&l.text))
        .filter(|l| !(is_all_caps(&l.text) && starts_with_conjunction(&l.text)))
        .filter(|l| has_content(&l.text))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|l| l.top);

    // 相邻的同一字号候选行合成标题块
    let mut blocks: Vec<Vec<&Line>> = Vec::new();
    for l in candidates {
        let start_new = match blocks.last() {
            None => true,
            Some(b) => {
                let p = b.last().unwrap();
                let h = p.height.max(l.height).max(8) as f64;
                let gap_ok = (l.top - p.top) as f64 <= h * 2.4;
                let score_ok = (l.score - p.score).abs() < 1.0;
                !(gap_ok && score_ok)
            }
        };
        if start_new {
            blocks.push(vec![l]);
        } else {
            blocks.last_mut().unwrap().push(l);
        }
    }

    // 选块：字号分数最高 → 字符数最多 → 位置最靠上
    let mut best: Option<&Vec<&Line>> = None;
    for b in &blocks {
        let max_score = b.iter().map(|l| l.score).fold(f64::MIN, f64::max);
        let chars: usize = b.iter().map(|l| l.text.chars().count()).sum();
        let top = b.first().map(|l| l.top).unwrap_or(0);
        let key = |bb: &Vec<&Line>| {
            let ms = bb.iter().map(|l| l.score).fold(f64::MIN, f64::max);
            let ch: usize = bb.iter().map(|l| l.text.chars().count()).sum();
            let tp = bb.first().map(|l| l.top).unwrap_or(0);
            ((ms * 10.0).round() as i64, ch as i64, -(tp as i64))
        };
        if best.map_or(true, |cur| key(b) > key(cur)) {
            best = Some(b);
        }
        let _ = (max_score, chars, top);
    }
    let best = best?;
    let joined = best
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let joined = tidy_text(&strip_markup(&joined));
    normalize_title(&joined)
}

// ---------- 首页文本启发式 ----------

fn text_heuristic_title(text: &str) -> Option<String> {
    let mut lines: Vec<(String, bool)> = Vec::new(); // (文本, 是否全大写)
    for raw in text.lines() {
        let line = tidy_text(&decode_entities(raw));
        if line.is_empty() {
            continue;
        }
        let char_n = line.chars().count();
        if char_n < 4 {
            continue;
        }
        if is_boilerplate(&line) {
            continue;
        }
        if !has_content(&line) {
            continue;
        }
        let lower = line.to_lowercase();
        // 作者行 / 报告编号行
        if lower.starts_with("by ")
            || lower.starts_with("by-")
            || lower.starts_with("by–")
            || lower.starts_with("by:")
        {
            continue;
        }
        lines.push((line, false));
    }
    // 标记全大写
    for item in lines.iter_mut() {
        item.1 = is_all_caps(&item.0);
    }

    let min_len = |s: &str| -> bool {
        let c = s.chars().count();
        if contains_cjk(s) {
            c >= 4
        } else {
            c >= 8
        }
    };

    // 找起始行：第一条长度够、像标题的行（跳过 "AND ..." 这类被截断的续行）
    let mut start_idx: Option<usize> = None;
    for (i, (line, _)) in lines.iter().enumerate() {
        if min_len(line) && !(is_all_caps(line) && starts_with_conjunction(line)) {
            start_idx = Some(i);
            break;
        }
    }
    let start = start_idx?;

    let mut block: Vec<String> = vec![lines[start].0.clone()];
    let mut prev_caps = lines[start].1;
    for (line, caps) in lines.iter().skip(start + 1) {
        let prev = block.last().unwrap().clone();
        let prev_trim = prev.trim_end();
        let prev_lower = prev_trim.to_lowercase();
        let ends_connector = prev_lower.ends_with(',')
            || prev_lower.ends_with(':')
            || prev_lower.ends_with('-')
            || prev_lower.ends_with('—')
            || [" of", " the", " and", " for", " in", " on", " to", " a", " an", " with", " by", " from", " at"]
                .iter()
                .any(|w| prev_lower.ends_with(w));
        let starts_lower = line
            .chars()
            .next()
            .map(|c| c.is_lowercase())
            .unwrap_or(false);
        let continues = ends_connector
            || (prev_caps && *caps)
            || (starts_lower && !contains_cjk(line));
        if !continues || line.chars().count() < 3 {
            break;
        }
        block.push(line.clone());
        prev_caps = *caps;
        // 行尾出现句末标点，说明标题已经结束
        if line
            .trim_end()
            .ends_with(['.', '?', '!', '。', '？', '！'])
        {
            break;
        }
    }

    let mut title = block.join(" ");
    // 全大写标题（老扫描报告）转成正常大小写，读起来更舒服
    let all_caps = is_all_caps(&title);
    if all_caps && !contains_cjk(&title) {
        title = title_case(&title);
    }
    normalize_title(&strip_markup(&title))
}

// ---------- 42md 兜底 ----------

fn title_from_42md(path: &Path) -> Option<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let local_bin = PathBuf::from(&home).join(".local/bin/42md");
    let bin = if local_bin.exists() {
        local_bin.to_string_lossy().into_owned()
    } else {
        "42md".to_string()
    };

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!(
        "pdfrename-{}-{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&tmp_dir).ok()?;
    let tmp_md = tmp_dir.join("out.md");

    let status = Command::new(&bin)
        .arg(path)
        .arg("--beside")
        .arg("-o")
        .arg(&tmp_md)
        .arg("-y")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok();
    let ok = status.map(|s| s.success()).unwrap_or(false);
    let result = if ok {
        fs::read_to_string(&tmp_md)
            .ok()
            .and_then(|content| parse_frontmatter_title(&content))
            .and_then(|t| normalize_title(&t))
    } else {
        None
    };
    let _ = fs::remove_dir_all(&tmp_dir);
    result
}

fn parse_frontmatter_title(md: &str) -> Option<String> {
    let mut lines = md.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("title:") {
            let v = rest.trim();
            let v = if v.len() >= 2
                && ((v.starts_with('"') && v.ends_with('"'))
                    || (v.starts_with('\'') && v.ends_with('\'')))
            {
                &v[1..v.len() - 1]
            } else {
                v
            };
            let v = v
                .replace("\\\"", "\"")
                .replace("\\\\", "\\");
            if !v.trim().is_empty() {
                return Some(v);
            }
        }
    }
    None
}

// ---------- 文本处理 ----------

fn strip_tags(s: &str) -> String {
    let re = Regex::new(r"<[^>]+>").unwrap();
    re.replace_all(s, " ").into_owned()
}

fn strip_markup(s: &str) -> String {
    let re = Regex::new(r"<[^>]+>").unwrap();
    let t = re.replace_all(s, " ");
    decode_entities(&t)
}

fn decode_entities(s: &str) -> String {
    let re = Regex::new(r"&(#x[0-9a-fA-F]+|#\d+|[a-zA-Z]+);").unwrap();
    re.replace_all(s, |caps: &regex::Captures| {
        let ent = &caps[1];
        if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
            if let Ok(v) = u32::from_str_radix(hex, 16) {
                if let Some(c) = char::from_u32(v) {
                    return c.to_string();
                }
            }
        } else if let Some(dec) = ent.strip_prefix('#') {
            if let Ok(v) = dec.parse::<u32>() {
                if let Some(c) = char::from_u32(v) {
                    return c.to_string();
                }
            }
        } else {
            let named = match ent {
                "amp" => "&",
                "lt" => "<",
                "gt" => ">",
                "quot" => "\"",
                "apos" => "'",
                "nbsp" => " ",
                _ => "",
            };
            if !named.is_empty() {
                return named.to_string();
            }
        }
        caps[0].to_string()
    })
    .into_owned()
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tidy_text(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| {
            if c == '\u{00A0}' || c == '\u{3000}' || c == '\t' || c == '\n' || c == '\r' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let s = collapse_ws(&s);
    clean_cjk_spaces(&s)
}

fn is_cjk(c: char) -> bool {
    let u = c as u32;
    (0x2E80..=0x9FFF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE4F).contains(&u)
        || (0xFF00..=0xFFEF).contains(&u)
        || (0x20000..=0x2FA1F).contains(&u)
        || (0xAC00..=0xD7AF).contains(&u)
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(is_cjk)
}

/// 去掉汉字之间多余的空格（中文文献的 PDF 提取常见）
fn clean_cjk_spaces(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == ' ' {
            let prev = out.chars().last();
            let next = chars[i + 1..].iter().find(|&&x| x != ' ').copied();
            if let (Some(p), Some(n)) = (prev, next) {
                if is_cjk(p) && is_cjk(n) {
                    i += 1;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn has_content(s: &str) -> bool {
    let total = s.chars().filter(|c| !c.is_whitespace()).count();
    if total == 0 {
        return false;
    }
    let meaningful = s
        .chars()
        .filter(|c| c.is_alphanumeric() || is_cjk(*c))
        .count();
    meaningful * 2 >= total && meaningful > 0
}

fn is_all_caps(s: &str) -> bool {
    let letters: Vec<char> = s
        .chars()
        .filter(|c| c.is_alphabetic() && !is_cjk(*c))
        .collect();
    letters.len() >= 7 && letters.iter().all(|c| c.is_uppercase())
}

fn starts_with_conjunction(s: &str) -> bool {
    let first = s.split_whitespace().next().unwrap_or("");
    matches!(
        first.to_lowercase().as_str(),
        "and" | "or" | "of" | "the" | "on" | "in" | "for" | "to" | "a" | "an" | "with" | "at" | "from"
    )
}

fn is_boilerplate(s: &str) -> bool {
    let l = s.to_lowercase();
    let pats = [
        "journal of",
        "journal ",
        "issn",
        "isbn",
        "www.",
        "http://",
        "https://",
        "available online",
        "downloaded",
        "copyright",
        "©",
        "all rights reserved",
        "received",
        "accepted",
        "abstract",
        "keywords",
        "to cite",
        "citation",
        "volume",
        "vol.",
        "published by",
        "published online",
        "doi:",
        "https://doi",
    ];
    if pats.iter().any(|p| l.contains(p)) {
        return true;
    }
    if l.starts_with("doi ") || l.starts_with("doi:") {
        return true;
    }
    // 报告编号 / 页眉行：ED 015 186、ECRS PRICE、REPOR T RESUMES 之类
    let compact: String = l.chars().filter(|c| !c.is_whitespace()).collect();
    if l.starts_with("ed ")
        || l.starts_with("ecrs")
        || compact.contains("reportresumes")
        || l.starts_with("descriptors")
        || l.starts_with("pub date")
        || l.starts_with("identifiers")
        || l.starts_with("sponsor")
        || l.starts_with("contract")
        || l.starts_with("clearinghouse")
        || l.starts_with("edrs")
        || l.starts_with("available from")
        || compact.starts_with("ed0")
        || compact.starts_with("ed1")
        || compact.starts_with("ed2")
    {
        return true;
    }
    false
}

fn title_case(s: &str) -> String {
    let stop = [
        "a", "an", "the", "and", "or", "but", "nor", "of", "in", "on", "at", "to", "for", "with",
        "by", "from", "as", "is", "are", "was", "were", "be", "been", "per", "via", "vs",
    ];
    let words: Vec<&str> = s.split_whitespace().collect();
    let n = words.len();
    words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let lw = w.to_lowercase();
            if i > 0 && i + 1 < n && stop.contains(&lw.as_str()) {
                lw
            } else {
                let mut chars = lw.chars();
                match chars.next() {
                    Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_doi(text: &str) -> Option<String> {
    let re = Regex::new(r#"10\.\d{4,9}/[^\s"']+"#).unwrap();
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for m in re.find_iter(text) {
        let mut d = m.as_str().to_string();
        // 修剪尾部标点 / 不配对的括号（合法 DOI 里可以有配对的括号和尖括号）
        loop {
            let last = d.chars().last();
            let unbalanced = |open: char, close: char| -> bool {
                d.matches(close).count() > d.matches(open).count()
            };
            match last {
                Some('.') | Some(',') | Some(';') | Some(':') | Some('。') | Some('，') => {
                    d.pop();
                }
                Some(')') if unbalanced('(', ')') => {
                    d.pop();
                }
                Some(']') if unbalanced('[', ']') => {
                    d.pop();
                }
                Some('}') if unbalanced('{', '}') => {
                    d.pop();
                }
                Some('>') if unbalanced('<', '>') => {
                    d.pop();
                }
                Some('<') if unbalanced('>', '<') => {
                    d.pop();
                }
                _ => break,
            }
        }
        if d.len() < 8 {
            continue;
        }
        let key = d.to_lowercase();
        if !counts.contains_key(&key) {
            order.push(d);
        }
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut best: Option<(String, usize)> = None;
    for d in order {
        let c = counts[&d.to_lowercase()];
        if best.as_ref().map_or(true, |(_, bc)| c > *bc) {
            best = Some((d, c));
        }
    }
    best.map(|(d, _)| d)
}

fn normalize_title(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{FEFF}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{00AD}'
            )
        })
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    let s = tidy_text(&cleaned);
    let s = s
        .trim()
        .trim_end_matches(['.', '。', ';', '；', ',', '，'])
        .trim()
        .to_string();
    if s.is_empty() {
        return None;
    }
    let char_n = s.chars().count();
    if !(3..=400).contains(&char_n) {
        return None;
    }
    let lower = s.to_lowercase();
    if [
        "untitled",
        "document",
        "no title",
        "unknown",
        "title",
        "scan",
        "image",
        "img",
        "microsoft word",
        "microsoft powerpoint",
        "powerpoint presentation",
    ]
    .iter()
    .any(|g| lower == *g)
    {
        return None;
    }
    if lower.starts_with("microsoft word -") || lower.starts_with("microsoft powerpoint -") {
        return None;
    }
    if ["http://", "https://", "www.", "@"]
        .iter()
        .any(|p| lower.contains(p))
    {
        return None;
    }
    if [".pdf", ".doc", ".docx", ".tex", ".indd", ".dvi", ".ps"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        return None;
    }
    if !s.chars().any(|c| c.is_alphanumeric() || is_cjk(c)) {
        return None;
    }
    Some(s)
}

/// 判断「现有文件名是否已经是标题名」：标题名本身，或标题名加 " (2)" 这类冲突序号
fn is_same_or_numbered(old_stem: &str, stem: &str) -> bool {
    if old_stem == stem {
        return true;
    }
    if let Some(rest) = old_stem.strip_prefix(stem) {
        let rest = rest.trim();
        if rest.starts_with('(') && rest.ends_with(')') && rest.len() >= 3 {
            let inner = &rest[1..rest.len() - 1];
            return !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit());
        }
    }
    false
}

/// 把标题清理成可用作文件名的部分（保留可读性：冒号变「 - 」，其他非法字符变空格）
fn sanitize_stem(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        match c {
            '/' | '\\' | '|' | '*' | '?' | '"' | '<' | '>' => out.push(' '),
            ':' => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push('-');
                out.push(' ');
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    let mut s = collapse_ws(&out);
    s = s.trim_matches(|c: char| c == ' ' || c == '.').to_string();
    if s.ends_with(" -") {
        s = s.trim_end_matches(" -").trim().to_string();
    }
    if s.len() > 200 {
        s = truncate_bytes(&s, 200);
        s = s
            .trim_end_matches(|c: char| c == ' ' || c == '-' || c == '.')
            .to_string();
    }
    s
}

fn truncate_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

// ---------- 测试 ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_colon_and_illegal() {
        assert_eq!(
            sanitize_stem("Careership: a sociological theory of career decision making"),
            "Careership - a sociological theory of career decision making"
        );
        assert_eq!(sanitize_stem("A/B? \"C\" <D>"), "A B C D");
        assert_eq!(sanitize_stem("  hello... "), "hello");
        assert_eq!(sanitize_stem("path:with:colons"), "path - with - colons");
    }

    #[test]
    fn normalize_rejects_junk() {
        assert!(normalize_title("untitled").is_none());
        assert!(normalize_title("Microsoft Word - draft.doc").is_none());
        assert!(normalize_title("paper.pdf").is_none());
        assert!(normalize_title("https://example.com/x").is_none());
        assert!(normalize_title("S.").is_none());
        assert!(normalize_title("").is_none());
        assert_eq!(normalize_title("A real title.").unwrap(), "A real title");
    }

    #[test]
    fn normalize_cleans_cjk_spaces_and_bom() {
        assert_eq!(
            normalize_title("\u{FEFF}脆 弱 的究竟是 什 么").unwrap(),
            "脆弱的究竟是什么"
        );
    }

    #[test]
    fn doi_most_frequent_and_trim() {
        let t = "see 10.1080/0142569970180102. and 10.1111/abc.123; again 10.1080/0142569970180102";
        assert_eq!(extract_doi(t).unwrap(), "10.1080/0142569970180102");
        assert_eq!(
            extract_doi("doi: 10.1002/(SICI)1097-4571(1998)49<1::AID-ASI1>3.0.CO;2-T").unwrap(),
            "10.1002/(SICI)1097-4571(1998)49<1::AID-ASI1>3.0.CO;2-T"
        );
        assert!(extract_doi("no doi here").is_none());
    }

    #[test]
    fn entities_decode() {
        assert_eq!(decode_entities("A &amp; B &#39;C&#x27; &lt;D&gt;"), "A & B 'C' <D>");
    }

    #[test]
    fn title_case_stopwords() {
        assert_eq!(
            title_case("INFORMATION AND DECISION THEORIES APPLIED TO COLLEGE CHOICE AND PLANNING"),
            "Information and Decision Theories Applied to College Choice and Planning"
        );
    }

    #[test]
    fn frontmatter_title_parse() {
        let md = "---\ntitle: \"Careership: a sociological theory\"\nsource: pdf\n---\nbody";
        assert_eq!(
            parse_frontmatter_title(md).unwrap(),
            "Careership: a sociological theory"
        );
        assert!(parse_frontmatter_title("no frontmatter").is_none());
    }

    #[test]
    fn truncate_on_char_boundary() {
        let s = "中".repeat(100); // 300 字节
        let t = truncate_bytes(&s, 200);
        assert!(t.len() <= 200);
        assert_eq!(t.chars().count(), 66);
    }

    #[test]
    fn all_caps_detection() {
        assert!(is_all_caps("INFORMATION AND DECISION THEORIES"));
        assert!(!is_all_caps("Application of the analytic"));
        assert!(!is_all_caps("脆弱的究竟是什么"));
    }

    #[test]
    fn same_or_numbered_stem() {
        assert!(is_same_or_numbered("Title", "Title"));
        assert!(is_same_or_numbered("Title (2)", "Title"));
        assert!(is_same_or_numbered("Title (17)", "Title"));
        assert!(!is_same_or_numbered("Title (2) extra", "Title"));
        assert!(!is_same_or_numbered("Another Title", "Title"));
        assert!(!is_same_or_numbered("Title ()", "Title"));
    }
}
