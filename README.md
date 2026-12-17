# pdfrename

按文章标题给 PDF 重命名的本地 Rust CLI。输入一条命令，即可把 PDF 文件名改成「文章标题.pdf」。

A local Rust CLI that renames PDF files to their article titles.

## 效果预览

```text
$ pdfrename --dry-run ~/Downloads/文献
预览模式（不改动文件），共 7 个 PDF

  0142569970180102.pdf
    → Careership - a sociological theory of career decision making.pdf
      [crossref · DOI 10.1080/0142569970180102]
  ED015486.pdf
    → Information and Decision Theories Applied to College Choice and Planning.pdf
      [text]
  ...

完成：待重命名 7 个
```

## 安装

### 方法一：下载预编译二进制（推荐，无需安装 Rust）

从 [Releases](https://github.com/zhangllu/pdfrename/releases) 下载对应平台的二进制（目前提供 macOS Apple Silicon），放到 `PATH` 里即可：

```bash
# 示例：macOS Apple Silicon
chmod +x pdfrename-macos-arm64
mv pdfrename-macos-arm64 ~/.local/bin/pdfrename
```

> 运行仍需 poppler（见下方「运行依赖」）。

### 方法二：从源码构建

```bash
git clone https://github.com/zhangllu/pdfrename.git
cd pdfrename
cargo build --release
cp target/release/pdfrename ~/.local/bin/pdfrename
```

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

# 不联网（跳过 Crossref DOI 查询，只用本地信息）
pdfrename --offline ~/Downloads/文献

# 机器可读输出
pdfrename --json --dry-run ~/Downloads/文献
```

完整参数：`pdfrename --help`

## 标题识别优先级

1. 首页 DOI → Crossref 查官方标题（联网；`--offline` 跳过）
2. PDF 内嵌元数据 Title（pdfinfo）
3. 首页版式：用 pdftohtml 的字号 / 加粗找标题行
4. 首页文本启发式（扫描件、ERIC 报告这类全大写标题，自动转成正常大小写）
5. 42md 兜底（安装了 42md 时，可选）

## 设计特色

### 多来源降级，而非单一猜测

常见的做法是读取第一页文本、猜一行像标题的字符串。这种方法在期刊页眉、扫描件、无元数据的 PDF 上很容易翻车。pdfrename 采用五层降级链（见上），每一层都带独立的「接受 + 拒绝」条件，识别不出就落到下一层；最终仍识别不出时保持原名，不影响同批其它文件。

### 来源可追溯

每个重命名结果都标注了标题来源（`crossref` / `metadata` / `layout` / `text` / `42md`），你一眼能判断这个标题有多可信，而不是得到一个黑箱结果。

### 拒绝比接受更重要

每一层都专门写了「什么不算标题」的过滤规则：`untitled`、期刊页眉、DOI/URL、`Microsoft Word -`、扫描报告的字段行等。识别准确靠的不是更聪明的猜，而是更严的拒。

### 组合开源工具，而非重造轮子

PDF 文本与版式解析复用开源工具 poppler（`pdfinfo` / `pdftotext` / `pdftohtml`，需自行安装，见「运行依赖」）；`42md` 是可选第三方工具，仅作标题兜底。只有 poppler 提供不了的信息（字号、加粗）才去解析底层格式。

### 单一静态二进制

用 Rust 编写，编译成单个可执行文件，不依赖 Python 环境，冷启动毫秒级；标题解析所需的外部命令见「运行依赖」。

## 安全设计

- 默认只改文件名，不覆盖已有文件；重名时自动加 ` (2)`、` (3)` 序号
- 已经是「标题名.pdf」或「标题名 (2).pdf」的文件自动跳过，可反复运行
- 文件名中的 `/ \ * ? " < > |` 变空格，冒号变 ` - `，过长按字符边界截断
- 未识别出标题时保持原名并提示

## 运行依赖

- poppler 的 `pdfinfo`、`pdftotext`、`pdftohtml`
  - macOS：`brew install poppler`
  - Debian / Ubuntu：`apt install poppler-utils`
- 可选：`42md`（标题兜底，不装也能用其余四种来源）

## 构建依赖

- Rust 工具链（`cargo`）

## License

[MIT](./LICENSE)
