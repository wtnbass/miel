# Syntax highlight の対応

`docs/design.md` の TUI 節を補足する参照資料。実際の判定は `src/highlight.rs::syntax_for_path` が正となる。

## 判定の順序

1. `path` の filename 全体を extension として引き当てる (`Dockerfile`、`CMakeLists.txt`、`Makefile` など、拡張子を持たないファイルを掬うため)
2. `path` の extension で引き当てる (`main.rs` → `rs`)
3. extension が [alias 表](#alias) に含まれていれば、alias 先の extension で再度引く

いずれも見つからないファイルは plain 表示 (色付けなし)。
5000 行を超えるファイルは初回描画の引っかかり防止のため常に plain。

hunk のハイライトは、両側の全文が渡された場合は hunk 直前までを prefix parse して parser state を継承する。片側が欠けた hunk は per-hunk の isolated stream にフォールバックし、少なくとも `-` / `+` 行の相互汚染は避ける。

## alias

two-face 0.5.1 の SyntaxSet では native に拾えないが、実質的に既存 syntax で読める形式を alias で吸収する。alias は「直接照合が全て外れたとき」だけ使うため、two-face が将来 native 対応した場合は自動的にそちらが優先される。

| 拡張子 | alias 先 | 備考 |
| --- | --- | --- |
| `.mjs` | JavaScript | ES module であることを明示する拡張子 |
| `.cjs` | JavaScript | CommonJS であることを明示する拡張子 |
| `.jsx` | TypeScriptReact | JavaScript syntax は JSX を解さず、閉じタグの `/` から後続行の色まで崩れる。TSX は JSX の上位集合 |
| `.jsonc` | JavaScript | VS Code の `settings.json`、`tsconfig.json` 系。`//` と `/* */` コメントも色付く |
| `.json5` | JavaScript | trailing comma、単一引用符、コメントを許容する JSON5 |
| `.jsonl` | JavaScript | JSON Lines。1 行 1 レコード形式 |
| `.ndjson` | JavaScript | Newline-Delimited JSON。`.jsonl` の別名 |

`.json` は native の JSON syntax を優先し、alias には落ちない。

## 対応言語 (代表例)

以下はカテゴリ別の代表例。SyntaxSet の全体は two-face 0.5.1 の `syntax::extra_newlines()` が正で、miel はそれを丸ごと取り込む。

### プログラミング言語

Rust (`.rs`)、Go (`.go`、`go.mod`、`go.sum`)、TypeScript (`.ts`、`.mts`、`.cts`)、TypeScriptReact (`.tsx`)、JavaScript (`.js`、`.htc`)、Python (`.py`、`.pyi`、`.pyx`、`SConstruct`、`Snakefile`)、Ruby (`.rb`、`Gemfile`、`Rakefile`、`Podfile`)、Java (`.java`)、Kotlin (`.kt`、`.kts`)、C (`.c`、`.h`)、C++ (`.cpp`、`.hpp`、`.cxx`)、C# (`.cs`、`.csx`)、Swift (`.swift`)、Zig (`.zig`、`.zon`)、Nim (`.nim`)、Elixir (`.ex`、`.exs`)、Elm (`.elm`)、Haskell (`.hs`)、OCaml (`.ml`、`.mli`)、F# (`.fs`、`.fsi`、`.fsx`)、Scala (`.scala`、`.sbt`、`.sc`)、Clojure (`.clj`、`.cljs`、`.cljc`、`.edn`)、Lua (`.lua`)、Perl (`.pl`、`.pm`)、PHP (`.php`)、Dart (`.dart`)、Julia (`.jl`)、Erlang (`.erl`、`.hrl`)、R (`.r`、`.R`)、MATLAB (`.matlab`)、Objective-C (`.m`)、Objective-C++ (`.mm`)、Ada (`.adb`、`.ads`)、Pascal (`.pas`)、Odin (`.odin`)、Crystal (`.cr`)、Lean 4 (`.lean`)、GDScript (`.gd`)、CoffeeScript (`.coffee`)、LiveScript (`.ls`)、ActionScript (`.as`)、Tcl (`.tcl`)、Racket (`.rkt`)、Lisp (`.lisp`、`.cl`、`.el`、`.scm`)、SML (`.sml`)、Idris (`.idr`)、Vyper (`.vy`)、Solidity (`.sol`)、WGSL (`.wgsl`)、GLSL (`.vert`、`.frag`、`.comp` ほか多数)、SystemVerilog (`.sv`、`.svh`)、Verilog (`.v`)、VHDL (`.vhd`)、Fortran (Fixed Form / Modern)、Assembly x86_64 (`.asm`、`.nasm`、`.yasm`)、LLVM (`.ll`)、QML (`.qml`)、Typst (`.typ`)、Cabal (`.cabal`)、Regular Expression (`.re`)

### スクリプト / シェル

Bash (`.sh`、`.bash`、`.zsh`、`.zshrc`、`PKGBUILD`、`ebuild`)、Fish (`.fish`)、Batch File (`.bat`、`.cmd`)、AWK (`.awk`)、Groovy (`.groovy`、`.gvy`、`.gradle`、`Jenkinsfile`)、AppleScript (`.applescript`)、VimL (`.vim`、`.vimrc`)、jq (`.jq`)

### Web / フロントエンド

HTML (`.html`、`.htm`、`.xhtml`)、CSS (`.css`)、SCSS (`.scss`)、Sass (`.sass`)、Less (`.less`)、Stylus (`.styl`、`.stylus`)、Vue Component (`.vue`、`.svlt`)、Svelte (`.svelte`)、HTML (Jinja2 / EEx / ERB / Twig / ASP / Tcl)、Jinja2 (`.j2`、`.jinja`)、GraphQL (`.graphql`、`.graphqls`、`.gql`)

### 設定 / データ

JSON (`.json`、`.sublime-*`、`.ipynb`、`Pipfile.lock`)、JSON (Terraform) (`tfstate`)、TOML (`.toml`、`Cargo.lock`、`Gopkg.lock`、`Pipfile`、`pdm.lock`、`poetry.lock`、`uv.lock`)、YAML (`.yaml`、`.yml`)、XML (`.xml`、`.xsd`、`.svg`、`.opml`、`.rss`)、INI (`.ini`、`.editorconfig`、`.pylintrc`、`.hgrc`)、DotENV (`.env`、`.envrc`、`.flaskenv` ほか多数)、Java Properties (`.properties`)、Requirements.txt (`requirements.txt`、`requirements.in`)、Protocol Buffer (`.proto`)、Protocol Buffer TEXT (`.pb.txt`、`.prototxt`)、jsonnet (`.jsonnet`、`.libsonnet`)、CSV (`.csv`)、TSV (`.tsv`)

### ビルド / パッケージ / インフラ as code

Makefile (`Makefile`、`.mk`)、CMake (`CMakeLists.txt`、`.cmake`)、CMakeCache、CMake C/C++ Header、Ninja (`.ninja`)、Nix (`.nix`)、Terraform (`.tf`、`.tfvars`、`.hcl`)、Puppet (`.pp`、`.epp`)、Dockerfile (`Dockerfile`、`.Dockerfile`)、NSIS (`.nsi`、`.nsh`)、NAnt (`build`)

### 版管理 / diff / log

Git Config (`.gitconfig`、`.gitmodules`)、Git Ignore (`.gitignore`)、Git Attributes (`.gitattributes`)、Git Commit (`COMMIT_EDITMSG`、`MERGE_MSG`)、Git Rebase Todo (`git-rebase-todo`)、Git Mailmap (`.mailmap`)、Git Log、Git Link (`.git`)、Diff (`.diff`、`.patch`)、Manpage (`.man`)、log (`.log`)

### ops / システムファイル

nginx (`nginx.conf`、`mime.types`、`fastcgi_params`)、Apache Conf (`.htaccess`、`.htpasswd`)、Crontab、fstab、resolv (`resolv.conf`)、syslog、SSH Config (`ssh_config`)、SSHD Config、Authorized Keys、Known Hosts、debsources (`sources.list`)、passwd、group、CpuInfo、MemInfo、Strace、HTTP Request and Response (`.http`)、Email (`.eml`、`.msg`)

### ドキュメント / マークアップ

Markdown (`.md`、`.markdown`、`.mdown`)、MultiMarkdown、reStructuredText (`.rst`、`.rest`)、AsciiDoc (`.adoc`、`.asciidoc`)、Textile (`.textile`)、LaTeX (`.tex`、`.ltx`)、TeX (`.sty`、`.cls`)、BibTeX (`.bib`)、MediaWiki (`.wiki`、`.mediawiki`)、Typst (`.typ`)、Typst Code、orgmode (`.org`)、Robot Framework (`.robot`)、Plain Text (`.txt`)、Todo.txt (`todo.txt`、`done.txt`)、Groff/troff、Graphviz DOT (`.dot`、`.gv`)、gnuplot (`.gp`、`.gpl`、`.plt`)、Rd (`.rd`)、Javadoc

## 主な未対応形式

拡張子照合にも alias 表にも載っておらず、plain 表示になる代表例:

- Astro (`.astro`)
- MDX (`.mdx`)
- Just (`.justfile`)
- 一部の tmLanguage が fancy-regex エンジンと非互換のため two-face 側で除外されている syntax (`docs/design.md` の TUI 節を参照)

必要になれば [alias](#alias) 表への追加、または two-face の upgrade を検討する。

## 更新指針

- two-face のバージョンを更新したら、この文書の未対応リストと alias 表を見直す
- alias 表を変更する場合は `src/highlight.rs::syntax_for_path` / `alias_extension` と、対応するテストも合わせて更新する
