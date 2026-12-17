# pdfrename

按文章标题给 PDF 重命名的本地 Rust CLI。输入一条命令即可把 PDF 改成「文章标题.pdf」。

## 用法

```bash
# 预览当前目录（不改名）
pdfrename --dry-run

# 重命名当前目录所有 PDF
pdfrename

# 处理指定文件或文件夹
pdfrename ~/Downloads/文献
pdfrename ~/Downloads/文献/0142569970180102.pdf

# 递归子文件夹
pdfrename -r ~/Downloads/文献

# 不联网（跳过 Crossref DOI 查询，只用本机信息）
pdfrename --offline ~/Downloads/文献

# 机器可读输出
pdfrename --json --dry-run ~/Downloads/文献
```

## 标题识别优先级

1. 首页 DOI → Crossref 查官方标题（联网；`--offline` 跳过）
2. PDF 内嵌元数据 Title（pdfinfo）
3. 首页版式：用 pdftohtml 的字号 / 加粗找标题行
4. 首页文本启发式（扫描件、ERIC 报告这类全大写标题，自动转成正常大小写）
5. 42md 兜底（本机装了 42md 时）

## 安全设计

- 默认只改文件名，不覆盖已有文件；重名时自动加 ` (2)`、` (3)` 序号
- 已经是「标题名.pdf」或「标题名 (2).pdf」的文件自动跳过，可反复运行
- 文件名中的 `/ \ * ? " < > |` 变空格，冒号变 ` - `，过长按字符边界截断
- 未识别出标题时保持原名并提示

## 依赖

- 构建：Rust（cargo）
- 运行：poppler 的 `pdfinfo`、`pdftotext`、`pdftohtml`（macOS 上 `brew install poppler`）
- 可选：`42md`（兜底）

## 构建与安装

```bash
cd ~/tools/pdfrename
cargo build --release
cp target/release/pdfrename ~/.local/bin/pdfrename
```
