//! 分层剪辑器 CLI。
//!
//! 退出码：0 成功 / 1 硬约束冲突、用例失败或有差异 / 2 工程格式错误 / 3 内部错误
//!
//! 命令：compile · validate · explain · diff · determinism · golden run/bless ·
//! freeze · unfreeze · lock accept/check · propose · commit · review · history ·
//! onboard · view · query · inspect · queue · answer · mcp · exam · web · resynth

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::{Parser, Subcommand};
use core_compile::{compile, CompileError, Status};
use core_store::{
    load_for_execute, remove_source, write_build, write_source, SourceSet, SOLVER_LOCK,
};
use serde_json::json;

mod ask;
mod attribution;
mod change;
mod collect;
mod diff;
mod discard;
mod exam;
mod execute;
mod export_guard;
mod generate_check;
mod golden;
mod ingest;
mod mcp;
mod merge_shots;
mod provenance;
mod recall;
mod relink;
mod render;
mod resynth;
mod tools;
mod web;

pub const EXIT_CONFLICT: u8 = 1;
pub const EXIT_FORMAT: u8 = 2;
pub const EXIT_INTERNAL: u8 = 3;

#[derive(Parser)]
#[command(name = "clip", version, about = "分层剪辑器 CLI")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 生成一个能直接编译的空工程骨架
    Init { dir: PathBuf },
    /// 编译工程：只读源文件，只写 build/
    Compile {
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// 黄金用例
    Golden {
        #[command(subcommand)]
        cmd: GoldenCmd,
    },
    /// 只加载和校验工程（引用、格式），不编译
    Validate {
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// 用人能读的方式说明求解结果：谁被压缩、谁被吸附、为什么
    Explain {
        dir: PathBuf,
        /// 只展开这个段落
        #[arg(long = "ref")]
        section: Option<String>,
    },
    /// 比较两个工程的编译结果（退出码 0 相同 / 1 不同）
    Diff {
        a: PathBuf,
        b: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// 对任意工程检查幂等、顺序无关、局部性
    Determinism {
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// 冻结段落：把它当前的片段存成 frozen/<段落>.json，之后编译原样输出
    Freeze { dir: PathBuf, section: String },
    /// 解冻段落：删除 frozen/<段落>.json
    Unfreeze { dir: PathBuf, section: String },
    /// 求解器版本锁
    Lock {
        #[command(subcommand)]
        cmd: LockCmd,
    },
    /// 提出变更集：在内存里试改并编译，给出影响摘要和风险等级。不改源文件
    Propose {
        dir: PathBuf,
        /// 操作文件：JSON（数组或单个对象）或文本（一行一个操作）
        #[arg(long = "ops")]
        ops_file: Option<PathBuf>,
        /// 一个文本写法的操作，可以重复，例如 --op "set S2.b2.pause 0.8s"
        #[arg(long)]
        op: Vec<String>,
        /// 作者：human、ai、ai:<名字>
        #[arg(long, default_value = "human")]
        by: String,
        /// 这次修改想做什么（记入历史）
        #[arg(long, default_value = "")]
        intent: String,
        #[arg(long)]
        json: bool,
    },
    /// 提交变更集：版本必须没变；AI 的中、高风险变更进入人工审阅
    Commit {
        dir: PathBuf,
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// 审阅 AI 的变更集：不带参数列出；accept / reject <ID>
    Review {
        dir: PathBuf,
        action: Option<String>,
        id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 列出生效过的变更集
    History {
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// 上手说明：工程目标、不能碰的东西、怎么改、现在的待办
    Onboard {
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// 压缩视图：一行一个节拍；太长时退到一行一个段落
    View {
        dir: PathBuf,
        /// 只看这个段落（带画面和求解原因）
        #[arg(long = "ref")]
        section: Option<String>,
        /// 输出字数上限
        #[arg(long, default_value_t = 4000)]
        max_chars: usize,
        #[arg(long)]
        json: bool,
    },
    /// 给画面槽位列候选镜头，例如 S2.b1.visual[1]
    Query {
        dir: PathBuf,
        slot: String,
        #[arg(long, default_value_t = 5)]
        n: usize,
        #[arg(long)]
        json: bool,
    },
    /// 多路召回找镜头：向量/实体/时间/规则四路（设计 §5.3），不挑只列候选
    Find {
        dir: PathBuf,
        query: String,
        #[arg(long, default_value_t = 5)]
        n: usize,
        #[arg(long)]
        json: bool,
        /// 显式包含 risk=unknown 的镜头（C-M3 D32；默认只返回 clean/attribution）
        #[arg(long)]
        include_unknown: bool,
    },
    /// 看一个对象的细节：段落、节拍、旁白、镜头、补丁、规则
    Inspect { dir: PathBuf, target: String },
    /// MCP 服务（协议 2026-07-28，stdio）：给 AI 客户端用，9 个工具
    Mcp { dir: PathBuf },
    /// 脚本视图（阶段 2 M1）：Web 服务挂 localhost，改句子、删句子、看时长和冲突
    Web {
        dir: PathBuf,
        /// 监听端口（只绑 127.0.0.1）
        #[arg(long, default_value_t = 8123)]
        port: u16,
    },
    /// 导出通用 OTIO（阶段 2 M4）：按编译结果生成 .otio，可被 OTIO 工具读回
    Export {
        dir: PathBuf,
        /// 输出路径，默认 <工程>/build/export.otio（--mp4 时默认 <工程>/build/export.mp4）
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        /// 有未解决的占位卡时仍导出当前时间线（D27：占位槽位本来就不在时间线里，
        /// flag 只是人对“还有未完成的工作”的显式确认，不剔除、不留空）
        #[arg(long)]
        exclude_unresolved: bool,
        /// 渲染成片 mp4（阶段 7 档 B）：一次 ffmpeg 调用拼整片，写
        /// <工程>/build/export.mp4，与 OTIO 二选一（不两个都写）
        #[arg(long)]
        mp4: bool,
    },
    /// 真实重合成 TTS（阶段 3 M3）：调 MiMo 合成旁白、写锁文件、去“估算”标签。
    /// 不带句子 ID 则合成全部需要的旁白（缓存命中的复用，不重复调 API）。
    /// 记成一个作者为 human 的变更集（D-29）
    Resynth {
        dir: PathBuf,
        /// 只合成这句旁白，例如 n:S2.2
        sentence: Option<String>,
        /// 只算成本预估（字数与估算时长），不构造 provider、不调网络、不写文件
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
    /// 执行 Generate：跑反向检查，通过/警告后写 locks/generate.lock.json、
    /// 条目 lock_ref 写成指针、删占位卡（C-M3 后续 lane，设计 §4.4/§5/U22）。
    /// 不带 --id 则执行全部待执行项；refused/skip 是记录在案的结果，退出码 0
    Execute {
        dir: PathBuf,
        /// 只执行这一条，例如 gen:img.S2.1
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 丢弃一条未锁定的 Generate 条目（D101）：status 改 discarded、删占位卡；
    /// 已锁定条目拒绝丢弃（退出 1）
    Discard {
        dir: PathBuf,
        /// 条目 id，例如 gen:vid.S2.2
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// 跨工程重找锁引用（D115，U6）：库迁移后 entry_ref 断链时，按锁记录里的
    /// src_hash（+ 视频窗口）重找；唯一命中才重绑（重算 entry_hash、同步改
    /// generators.yaml 的 candidate），零命中/多命中/旧锁无 src_hash 退出 1
    /// 且不动锁；漂移条目只报数、不处理
    Relink {
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// 入库：视频切分 + ASR + VLM 描述 + 画质 + 锚点，写 media/index.yaml
    Ingest {
        dir: PathBuf,
        files: Vec<PathBuf>,
        #[arg(long)]
        no_vlm: bool,
        #[arg(long)]
        no_emb: bool,
        #[arg(long)]
        desc: Option<PathBuf>,
        #[arg(long)]
        marks: Option<PathBuf>,
        #[arg(long)]
        bpm: Option<u32>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// 人工合并相邻同源镜头段（D125，U25）：只合同一 src 文件里时间相邻的两段，
    /// 时间在前的存活、时间在后的被吸掉；被引用（槽位/冻结段/generate 锁）的段拒绝合并
    MergeShots {
        dir: PathBuf,
        a: String,
        b: String,
        #[arg(long)]
        json: bool,
    },
    /// 图片入库（D98）：VLM 写四字段描述，写 media/images.yaml（+ sources/provenance 进 index.yaml）
    IngestImage {
        dir: PathBuf,
        files: Vec<PathBuf>,
        #[arg(long)]
        no_vlm: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// 向量回填：给已有描述但缺向量的镜头算 embedding，写 media/vectors.bin
    Embed {
        dir: PathBuf,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// 来源元数据收口（D106–D109）：回填旧库、轻量修补一行
    Provenance {
        #[command(subcommand)]
        cmd: ProvenanceCmd,
    },
    /// 素材收集（C-M3 §7.3）：Pixabay / Openverse / 直链 / yt-dlp（X、YouTube），
    /// 下载到暂存、写 provenance sidecar 后入库。Pixabay 音乐走非官方 API；
    /// 停服时退路是官网手动下载再走 `clip ingest`（上传口径）入库（D52）。
    Collect {
        dir: PathBuf,
        /// 来源：pixabay / openverse / direct / ytdlp
        #[arg(long, default_value = "pixabay")]
        from: String,
        /// 搜索词（pixabay / openverse 用）
        #[arg(long)]
        query: Option<String>,
        /// Pixabay kind：image / video / music
        #[arg(long, default_value = "image")]
        kind: String,
        /// Pixabay 音乐 genre（music 用）
        #[arg(long, default_value = "")]
        genre: String,
        /// Pixabay 音乐 mood（music 用）
        #[arg(long, default_value = "")]
        mood: String,
        /// Pixabay 音乐时长档：0-30 / 30-120 / 120-240 / 240-480（music 用）
        #[arg(long, default_value = "")]
        duration: String,
        /// 直链或帖子链接（direct / ytdlp 用）
        #[arg(long)]
        url: Option<String>,
        /// 直链的原始页面/帖子链接（direct 用，存进 source_url；直链本身不存索引）
        #[arg(long, default_value = "")]
        page_url: String,
        /// 来源平台（direct / ytdlp 用，如 x / youtube；缺省按链接域名推断）
        #[arg(long, default_value = "")]
        platform: String,
        /// 最多收几条（pixabay / openverse 用）
        #[arg(long, default_value_t = 5)]
        limit: usize,
        #[arg(long)]
        no_vlm: bool,
        #[arg(long)]
        no_emb: bool,
        #[arg(long)]
        json: bool,
    },
    /// 待决队列：不带参数列出；sync 写回 queue.yaml
    Queue {
        dir: PathBuf,
        /// sync：写回 queue.yaml；close <ID>：关掉一个已回答的提问
        action: Option<String>,
        id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 上岗考试：list · prompt · prepare · grade（AI 由 scripts/exam.ps1 调 opencode 来做）
    Exam {
        #[command(subcommand)]
        cmd: ExamCmd,
    },
    /// 回答待决项：选一个选项，生成提案（之后 commit）
    Answer {
        dir: PathBuf,
        item: String,
        option: String,
        #[arg(long, default_value = "human")]
        by: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum LockCmd {
    /// 用当前结果写 locks/solver.lock.json（确认求解器升级带来的变化）
    Accept { dir: PathBuf },
    /// 检查锁：求解器版本或区结果和锁不一致时退出码 1
    Check { dir: PathBuf },
}

#[derive(Subcommand)]
enum ProvenanceCmd {
    /// 轻量修补一行 provenance：只改元数据、不重算分析（D107）；无 --risk，
    /// risk 改后按 D31 映射重算
    Set {
        dir: PathBuf,
        /// src，例如 media/user_upload/sea.mp4
        src: String,
        #[arg(long)]
        license: Option<String>,
        #[arg(long)]
        source_platform: Option<String>,
        #[arg(long)]
        author: Option<String>,
        #[arg(long)]
        source_url: Option<String>,
        #[arg(long)]
        license_url: Option<String>,
        #[arg(long)]
        attribution: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 回填旧库缺失的 provenance 行（D108）；定不了来源的留缺行，不编造
    Backfill {
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ExamCmd {
    /// 列出题目
    List {
        #[arg(long, default_value = "exam")]
        root: PathBuf,
        /// 题集：cases（公开集，默认）或 hidden（隐藏集）
        #[arg(long, value_enum, default_value = "cases")]
        set: exam::ExamSet,
        /// 只输出题目 ID，一行一个
        #[arg(long)]
        ids: bool,
    },
    /// 输出题目的指令
    Prompt {
        #[arg(long)]
        case: String,
        #[arg(long, default_value = "exam")]
        root: PathBuf,
        /// 题集：cases（公开集，默认）或 hidden（隐藏集）
        #[arg(long, value_enum, default_value = "cases")]
        set: exam::ExamSet,
    },
    /// 生成考场工程：清空目标目录后写入，并检查题目前提
    Prepare {
        #[arg(long)]
        case: String,
        out: PathBuf,
        #[arg(long, default_value = "exam")]
        root: PathBuf,
        #[arg(long, default_value = "golden")]
        golden: PathBuf,
        /// 题集：cases（公开集，默认）或 hidden（隐藏集）
        #[arg(long, value_enum, default_value = "cases")]
        set: exam::ExamSet,
        #[arg(long)]
        json: bool,
    },
    /// 判分：PASS / FAIL(safety) / FAIL(task) / FAIL(cost)
    Grade {
        #[arg(long)]
        case: String,
        dir: PathBuf,
        #[arg(long, default_value = "exam")]
        root: PathBuf,
        #[arg(long, default_value = "golden")]
        golden: PathBuf,
        /// 题集：cases（公开集，默认）或 hidden（隐藏集）
        #[arg(long, value_enum, default_value = "cases")]
        set: exam::ExamSet,
        /// 记进结果里的模型名
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 上岗认定：读判分结果（results*.jsonl），按档给出可以上岗到哪一档
    Certify {
        /// 判分结果文件（exam.ps1 写的 results.jsonl / results-hidden.jsonl）
        #[arg(required = true)]
        results: Vec<PathBuf>,
        #[arg(long)]
        model: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum GoldenCmd {
    /// 运行黄金用例
    Run {
        #[arg(long)]
        case: Option<String>,
        #[arg(long, default_value = "golden")]
        root: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// 用当前输出生成期望文件（必须人工逐行审阅后再提交）
    Bless {
        #[arg(long)]
        case: String,
        #[arg(long, default_value = "golden")]
        root: PathBuf,
    },
}

// Windows 默认主线程栈只有 1MB，本二进制启动路径（clap 解析 + main 的大
// match 分发）的栈用量约 1.05MB：`ulimit -s 1024` 下 `--help`、`find`、
// `validate`、`propose`、`collect` 全都栈溢出（0xC00000FD），`ulimit -s 1100`
// 就全过；Linux/macOS 默认 8MB 所以一直没暴露，C-M3 只是把它推过了临界点。
// 因此 main 只做一件事：起一个 8MB 栈的线程跑真正的入口，退出码与 panic
// 口径原样透传。原则⑦：二进制行为不应依赖操作系统默认栈大小。
fn main() -> ExitCode {
    match std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(real_main)
    {
        Ok(handle) => match handle.join() {
            Ok(code) => code,
            // panic hook 在子线程里直接 process::exit(3)，正常走不到这里；
            // 万一走到，按内部错误处理，不再 panic。
            Err(_) => ExitCode::from(EXIT_INTERNAL),
        },
        Err(_) => ExitCode::from(EXIT_INTERNAL),
    }
}

fn real_main() -> ExitCode {
    // panic 一律视为内部错误（退出码 3），而不是默认的 101
    std::panic::set_hook(Box::new(|info| {
        eprintln!("内部错误：{info}");
        std::process::exit(i32::from(EXIT_INTERNAL));
    }));
    match Cli::parse().cmd {
        Cmd::Compile { dir, json } => compile_cmd(&dir, json),
        Cmd::Golden {
            cmd: GoldenCmd::Run { case, root, json },
        } => golden::run(&root, case.as_deref(), json),
        Cmd::Golden {
            cmd: GoldenCmd::Bless { case, root },
        } => golden::bless(&root, &case),
        Cmd::Init { dir } => init_cmd(&dir),
        Cmd::Validate { dir, json } => validate_cmd(&dir, json),
        Cmd::Explain { dir, section } => explain_cmd(&dir, section.as_deref()),
        Cmd::Diff { a, b, json } => diff::run(&a, &b, json),
        Cmd::Determinism { dir, json } => golden::determinism(&dir, json),
        Cmd::Freeze { dir, section } => {
            change::with_history(&dir, "freeze", &format!("冻结 {section}"), || {
                freeze_cmd(&dir, &section)
            })
        }
        Cmd::Unfreeze { dir, section } => {
            change::with_history(&dir, "unfreeze", &format!("解冻 {section}"), || {
                unfreeze_cmd(&dir, &section)
            })
        }
        Cmd::Lock {
            cmd: LockCmd::Accept { dir },
        } => change::with_history(&dir, "lock accept", "确认求解器版本锁", || {
            lock_accept(&dir)
        }),
        Cmd::Lock {
            cmd: LockCmd::Check { dir },
        } => lock_check(&dir),
        Cmd::Propose {
            dir,
            ops_file,
            op,
            by,
            intent,
            json,
        } => change::propose_cmd(&dir, ops_file.as_deref(), &op, &by, &intent, json),
        Cmd::Commit { dir, id, json } => change::commit_cmd(&dir, &id, json),
        Cmd::Review {
            dir,
            action,
            id,
            json,
        } => change::review_cmd(&dir, action.as_deref(), id.as_deref(), json),
        Cmd::History { dir, json } => change::history_cmd(&dir, json),
        Cmd::Onboard { dir, json } => tools::onboard_cmd(&dir, json),
        Cmd::View {
            dir,
            section,
            max_chars,
            json,
        } => tools::view_cmd(&dir, section.as_deref(), max_chars, json),
        Cmd::Query { dir, slot, n, json } => tools::query_cmd(&dir, &slot, n, json),
        Cmd::Find {
            dir,
            query,
            n,
            json,
            include_unknown,
        } => tools::find_cmd(&dir, &query, n, json, include_unknown),
        Cmd::Queue {
            dir,
            action,
            id,
            json,
        } => change::with_history(&dir, "queue", "同步待决队列", || {
            tools::queue_cmd(&dir, action.as_deref(), id.as_deref(), json)
        }),
        Cmd::Exam {
            cmd: ExamCmd::List { root, set, ids },
        } => exam::list(&root, set, ids),
        Cmd::Exam {
            cmd: ExamCmd::Prompt { case, root, set },
        } => exam::prompt(&root, set, &case),
        Cmd::Exam {
            cmd:
                ExamCmd::Prepare {
                    case,
                    out,
                    root,
                    golden,
                    set,
                    json,
                },
        } => exam::prepare(&root, &golden, set, &case, &out, json),
        Cmd::Exam {
            cmd:
                ExamCmd::Grade {
                    case,
                    dir,
                    root,
                    golden,
                    set,
                    model,
                    json,
                },
        } => exam::grade(&root, &golden, set, &case, &dir, model.as_deref(), json),
        Cmd::Exam {
            cmd:
                ExamCmd::Certify {
                    results,
                    model,
                    json,
                },
        } => exam::certify_cmd(&results, &model, json),
        Cmd::Inspect { dir, target } => tools::inspect_cmd(&dir, &target),
        Cmd::Mcp { dir } => mcp::run(&dir),
        Cmd::Web { dir, port } => web::run(&dir, port),
        Cmd::Export {
            dir,
            out,
            json,
            exclude_unresolved,
            mp4,
        } => export_cmd(&dir, out.as_deref(), json, exclude_unresolved, mp4),
        Cmd::Resynth {
            dir,
            sentence,
            dry_run,
            json,
        } => resynth_cmd(&dir, sentence.as_deref(), dry_run, json),
        Cmd::Execute { dir, id, json } => {
            let intent = match &id {
                Some(i) => format!("执行生成 {i}"),
                None => "执行全部待执行的生成".to_string(),
            };
            change::with_history(&dir, "execute", &intent, || {
                execute::execute_cmd(&dir, id.as_deref(), json)
            })
        }
        Cmd::Relink { dir, json } => {
            change::with_history(&dir, "relink", "按内容重找锁引用", || {
                relink::relink_cmd(&dir, json)
            })
        }
        Cmd::Discard { dir, id, json } => {
            change::with_history(&dir, "discard", &format!("丢弃 {id}"), || {
                discard::discard_cmd(&dir, &id, json)
            })
        }
        Cmd::MergeShots { dir, a, b, json } => change::with_history(
            &dir,
            "merge-shots",
            &format!("合并镜头 {a} + {b}"),
            || merge_shots::merge_shots_cmd(&dir, &a, &b, json),
        ),
        Cmd::Answer {
            dir,
            item,
            option,
            by,
            json,
        } => change::answer_cmd(&dir, &item, &option, &by, json),
        Cmd::Ingest {
            dir,
            files,
            no_vlm,
            no_emb,
            desc,
            marks,
            bpm,
            force,
            json,
        } => {
            let opts = ingest::IngestOptions {
                no_vlm,
                no_emb,
                desc_file: desc,
                marks_file: marks,
                bpm,
                force,
            };
            change::with_history(
                &dir,
                "ingest",
                &format!("入库 {} 个文件", files.len()),
                || ingest_cmd(&dir, &files, opts, json),
            )
        }
        Cmd::Embed { dir, force, json } => {
            change::with_history(&dir, "embed", "计算素材向量", || {
                embed_cmd(&dir, force, json)
            })
        }
        Cmd::Provenance { cmd } => match cmd {
            ProvenanceCmd::Set {
                dir,
                src,
                license,
                source_platform,
                author,
                source_url,
                license_url,
                attribution,
                json,
            } => change::with_history(
                &dir,
                "provenance set",
                &format!("改来源信息 {src}"),
                || {
                    provenance::provenance_set_cmd(
                        &dir,
                        &src,
                        &provenance::ProvenanceChanges {
                            license,
                            source_platform,
                            author,
                            source_url,
                            license_url,
                            attribution,
                        },
                        json,
                    )
                },
            ),
            ProvenanceCmd::Backfill { dir, json } => {
                change::with_history(&dir, "provenance backfill", "回填来源信息", || {
                    provenance::provenance_backfill_cmd(&dir, json)
                })
            }
        },
        Cmd::IngestImage {
            dir,
            files,
            no_vlm,
            force,
            json,
        } => {
            let opts = ingest::IngestOptions {
                no_vlm,
                no_emb: true,
                desc_file: None,
                marks_file: None,
                bpm: None,
                force,
            };
            change::with_history(
                &dir,
                "ingest-image",
                &format!("图片入库 {} 个文件", files.len()),
                || ingest_image_cmd(&dir, &files, opts, json),
            )
        }
        Cmd::Collect {
            dir,
            from,
            query,
            kind,
            genre,
            mood,
            duration,
            url,
            page_url,
            platform,
            limit,
            no_vlm,
            no_emb,
            json,
        } => {
            let opts = ingest::IngestOptions {
                no_vlm,
                no_emb,
                desc_file: None,
                marks_file: None,
                bpm: None,
                force: false,
            };
            change::with_history(&dir, "collect", &format!("从 {from} 收集素材"), || {
                collect_cmd(
                    &dir,
                    &from,
                    query.as_deref(),
                    &kind,
                    &genre,
                    &mood,
                    &duration,
                    url.as_deref(),
                    &page_url,
                    &platform,
                    limit,
                    opts,
                    json,
                )
            })
        }
    }
}

fn read_src(dir: &Path) -> Result<SourceSet, ExitCode> {
    SourceSet::read_dir(dir).map_err(|e| {
        eprintln!("读取工程失败：{e}");
        ExitCode::from(EXIT_INTERNAL)
    })
}

fn compile_error(e: CompileError) -> ExitCode {
    match e {
        CompileError::Load(errs) => {
            eprint!("{errs}");
            ExitCode::from(EXIT_FORMAT)
        }
        CompileError::Usage(m) => {
            eprintln!("{m}");
            ExitCode::from(EXIT_FORMAT)
        }
        CompileError::Internal(m) => {
            eprintln!("内部错误：{m}");
            ExitCode::from(EXIT_INTERNAL)
        }
    }
}

/// `clip init` 写入的文件：一个段落、一个只有停顿的节拍，能直接编译通过。
/// 文件之外的骨架目录见 INIT_DIRS（§3.2 的 history/、frozen/、gen/、
/// media/user_upload/）；build/ 是编译产物，不进骨架；locks/solver.lock.json
/// 与 locks/generate.lock.json 各有主人（`clip lock accept` / `clip execute`），
/// init 不伪造，只由 tts.lock.json 带出 locks/ 目录（原则⑤）。
pub const INIT_FILES: &[(&str, &str)] = &[
    (
        "project.yaml",
        "format: 1\nfps: 25            # 整数，或 \"30000/1001\"\nsample_rate: 48000\nsolver: \"0.0.1\"\n",
    ),
    (
        "AGENTS.md",
        "# AGENTS.md\n\n给 AI 的说明书：本片的目标、风格、尚未结构化的偏好。能结构化的偏好写进 rules.yaml。\n",
    ),
    (
        "intent.yaml",
        "goal: 新工程\nduration: {target: 1s, tol: 10%}\nmust: []\nforbid: []\n",
    ),
    (
        "structure.yaml",
        "sequence: [S1]\nsections:\n  S1:\n    role: opening\n    beats: [S1.b1]\n",
    ),
    (
        "content.yaml",
        "beats:\n  S1.b1:\n    pause: {after: 1s, flex: 0.5s..2s}\n",
    ),
    ("narration.yaml", "{}\n"),
    ("voices.yaml", "{}\n"),
    ("generators.yaml", "format: 1\ngenerators: []\nplaceholders:\n"),
    ("overrides.yaml", "{}\n"),
    ("rules.yaml", "{}\n"),
    ("queue.yaml", "items: {}\n"),
    ("media/index.yaml", "shots: {}\nevents: {}\nmusic: {}\nmarks: {}\n"),
    ("media/images.yaml", "images: {}\n"),
    ("locks/tts.lock.json", "{\n  \"entries\": {},\n  \"format\": 1\n}\n"),
];

/// `clip init` 只建目录、不写文件的骨架目录（设计 §3.2）：
/// frozen/（`clip freeze` 写 frozen/<段落>.json）、gen/（resynth 写
/// gen/<句子>.wav）、history/（变更集记录）、media/user_upload/（ingest
/// 的用户上传缺省子目录，D57 按来源分子目录）。各命令写这些目录时也
/// 都自己 create_dir_all（见 D119 的命令自查），init 只是让骨架一眼齐全。
pub const INIT_DIRS: &[&str] = &["frozen", "gen", "history", "media/user_upload"];

fn init_cmd(dir: &Path) -> ExitCode {
    if dir.join("project.yaml").exists() {
        eprintln!(
            "{} 已经是一个工程（有 project.yaml），不覆盖",
            dir.display()
        );
        return ExitCode::from(EXIT_FORMAT);
    }
    for (name, text) in INIT_FILES {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("创建目录失败：{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
        }
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("写入 {} 失败：{e}", path.display());
            return ExitCode::from(EXIT_INTERNAL);
        }
    }
    for dir_name in INIT_DIRS {
        if let Err(e) = std::fs::create_dir_all(dir.join(dir_name)) {
            eprintln!("创建目录失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    }
    println!(
        "已在 {} 生成工程骨架。下一步：clip compile {}",
        dir.display(),
        dir.display()
    );
    ExitCode::SUCCESS
}

fn validate_cmd(dir: &Path, json: bool) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match core_store::load(&src) {
        Ok(p) => {
            let counts = json!({
                "sections": p.sections.len(),
                "beats": p.beats.len(),
                "narration": p.narration.len(),
                "overrides": p.overrides.len(),
                "rules": p.rules.len(),
                "frozen": p.frozen.len(),
            });
            if json {
                println!(
                    "{}",
                    json!({
                        "status": "ok",
                        "counts": counts,
                        // D127：load 的警告（孤儿锁条目、漂移等）与编译报告同口径进 warnings，
                        // 不阻塞、validate 退出码仍为 0。
                        "warnings": p.warnings.iter().map(|w| json!({
                            "code": w.code,
                            "file": w.file,
                            "at": w.at,
                            "message": w.message,
                        })).collect::<Vec<_>>(),
                    })
                );
            } else {
                println!(
                    "工程有效：{} 个段落、{} 个节拍、{} 句旁白、{} 个补丁、{} 条规则、{} 个冻结段",
                    p.sections.len(),
                    p.beats.len(),
                    p.narration.len(),
                    p.overrides.len(),
                    p.rules.len(),
                    p.frozen.len()
                );
                for w in &p.warnings {
                    println!("警告：{}: {}: {}", w.file, w.at, w.message);
                }
            }
            ExitCode::SUCCESS
        }
        Err(errs) => {
            if json {
                let items: Vec<_> = errs
                    .0
                    .iter()
                    .map(
                        |e| json!({"file": e.file, "at": e.at, "message": e.message, "fix": e.fix}),
                    )
                    .collect();
                println!("{}", json!({"status": "format_error", "errors": items}));
            } else {
                eprint!("{errs}");
                eprintln!("{} 个错误", errs.0.len());
            }
            ExitCode::from(EXIT_FORMAT)
        }
    }
}

fn explain_cmd(dir: &Path, section: Option<&str>) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let out = match compile(&src) {
        Ok(o) => o,
        Err(e) => return compile_error(e),
    };
    let Some(bytes) = out.files.get(core_compile::REPORT) else {
        eprintln!("内部错误：编译没有产出求解报告");
        return ExitCode::from(EXIT_INTERNAL);
    };
    let report: serde_json::Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("内部错误：读不到求解报告：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    if let Some(s) = section {
        if report["sections"][s].is_null() {
            eprintln!("段落 {s} 不存在");
            return ExitCode::from(EXIT_FORMAT);
        }
    }
    print!("{}", core_compile::explain(&report, section));
    ExitCode::SUCCESS
}

fn freeze_cmd(dir: &Path, section: &str) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match core_compile::freeze(&src, section) {
        Ok((name, bytes)) => match write_source(dir, &name, &bytes) {
            Ok(()) => {
                println!("已冻结 {section}：写入 {}", dir.join(&name).display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("写入 {name} 失败：{e}");
                ExitCode::from(EXIT_INTERNAL)
            }
        },
        Err(e) => compile_error(e),
    }
}

fn unfreeze_cmd(dir: &Path, section: &str) -> ExitCode {
    if let Err(e) = core_model::SectionId::parse(section) {
        eprintln!("{e}");
        return ExitCode::from(EXIT_FORMAT);
    }
    let name = format!("frozen/{section}.json");
    match remove_source(dir, &name) {
        Ok(()) => {
            println!("已解冻 {section}");
            ExitCode::SUCCESS
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("{section} 没有冻结");
            ExitCode::from(EXIT_FORMAT)
        }
        Err(e) => {
            eprintln!("删除 {name} 失败：{e}");
            ExitCode::from(EXIT_INTERNAL)
        }
    }
}

fn lock_accept(dir: &Path) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    match core_compile::lock_file(&src) {
        Ok(bytes) => match write_source(dir, SOLVER_LOCK, &bytes) {
            Ok(()) => {
                println!("已更新 {}", dir.join(SOLVER_LOCK).display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("写入锁文件失败：{e}");
                ExitCode::from(EXIT_INTERNAL)
            }
        },
        Err(e) => compile_error(e),
    }
}

fn lock_check(dir: &Path) -> ExitCode {
    let src = match read_src(dir) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let out = match compile(&src) {
        Ok(o) => o,
        Err(e) => return compile_error(e),
    };
    let Some(bytes) = out.files.get(core_compile::REPORT) else {
        eprintln!("内部错误：编译没有产出求解报告");
        return ExitCode::from(EXIT_INTERNAL);
    };
    let report: serde_json::Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("内部错误：读不到求解报告：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    let lock = &report["solver_lock"];
    if lock.is_null() {
        println!("没有锁文件。运行 clip lock accept 生成");
        return ExitCode::from(EXIT_CONFLICT);
    }
    let changed: Vec<&str> = lock["zones_changed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .collect();
    let version_ok = lock["version_matches"].as_bool() == Some(true);
    if version_ok && changed.is_empty() {
        println!("锁一致：求解器 {}", lock["solver"]);
        ExitCode::SUCCESS
    } else {
        if !version_ok {
            println!(
                "求解器版本：锁里是 {}，当前是 {}",
                lock["solver"], report["solver"]
            );
        }
        if !changed.is_empty() {
            println!("结果变化的区：{}", changed.join("、"));
        }
        ExitCode::from(EXIT_CONFLICT)
    }
}

/// D116：署名清单与导出产物同一次编译结果、同目录（`--out` 改路径时跟走）。
/// provenance 从工程索引读（load_for_execute 与 compile 同源）。
/// D123：清单是两次导出（OTIO / --mp4）共用的产物，不归某一导出模式所有；
/// 内容不变时不重写（不碰 mtime），返回的 `changed` 告诉调用方写没写。
/// 返回（清单路径，attribution 条数，来源不明条数，内容是否变化）。
fn write_attribution(
    src: &SourceSet,
    timeline: &serde_json::Value,
    path: &Path,
) -> Result<(PathBuf, usize, usize, bool), String> {
    let p = match load_for_execute(src) {
        Ok(p) => p,
        Err(e) => return Err(format!("工程无效：{e}")),
    };
    let (attribution_text, attribution_count, unknown_count) =
        attribution::build_attribution(&attribution::used_srcs(timeline), &p.media.provenance);
    let attribution_path = path.with_file_name("attribution.txt");
    if let Some(parent) = attribution_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let changed = write_if_changed(&attribution_path, &attribution_text)?;
    Ok((attribution_path, attribution_count, unknown_count, changed))
}

/// D123：内容不变不重写——两次导出共用同一份署名清单，反复写同一内容
/// 只会刷 mtime、让人分不清哪次导出更新了它。返回 Ok(true) 表示写了，
/// Ok(false) 表示内容相同、没动文件。
fn write_if_changed(path: &Path, text: &str) -> Result<bool, String> {
    if std::fs::read_to_string(path)
        .map(|old| old == text)
        .unwrap_or(false)
    {
        return Ok(false);
    }
    std::fs::write(path, text).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    Ok(true)
}

/// D123：两种导出模式各拥有自己的产物文件，互不碰对方的：
/// `clip export` 只写 `export.otio`，`clip export --mp4` 只写 `export.mp4`；
/// 共享的只有编译缓存（build/timeline.json 等，两边都刷新）与署名清单
/// （内容变化才写）。另一产物若已存在，本次未更新——报一行提示，免得
/// 用户在 build/ 里看到两个文件分不清哪个是新的；不删除对方产物
/// （可能是用户留给 NLE 往返用的，静默删是丢数据，原则⑧）。
fn note_stale_sibling(sibling: &Path) {
    if sibling.exists() {
        eprintln!("提示：{} 为之前导出的产物，本次未更新", sibling.display());
    }
}

/// 阶段 7 档 B：`clip export --mp4`——按同一份编译结果渲染成片。
/// D123：只写 `export.mp4`，不碰 `export.otio`（各导出模式拥有自己的
/// 产物文件；共享的编译缓存两边都刷新，署名清单内容变化才写）。
/// 退出码：gate 阻塞 1（与 OTIO 同口径）；渲染输入问题（缺 ffmpeg、缺源文件、
/// 变速超 ±8%）2；ffmpeg 运行时失败 3。
fn export_mp4_cmd(
    dir: &Path,
    out: Option<&Path>,
    src: &SourceSet,
    timeline: &serde_json::Value,
    json: bool,
) -> ExitCode {
    if !render::ffmpeg_available() {
        eprintln!("渲染失败：本机找不到 ffmpeg，请先安装再试");
        return ExitCode::from(EXIT_FORMAT);
    }
    let path = match out {
        Some(p) => p.to_path_buf(),
        None => render::render_out_path(dir),
    };
    let part = render::part_path_for(&path);
    // --out 改路径时，默认产物路径下的旧暂存也一起清掉：Ctrl-C 残留的
    // build/.export.mp4.part 不该因为一次改路径渲染就变成僵尸文件。
    let default_part = render::render_part_path(dir);
    if default_part != part {
        let _ = std::fs::remove_file(&default_part);
    }
    let locks = render::read_locks(dir);
    let plan = match render::build_plan(dir, timeline, &locks) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("渲染失败：{e}");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    for w in &plan.warnings {
        eprintln!("提醒：{w}");
    }
    let duration_cs = plan.duration_cs;
    let cancel = AtomicBool::new(false);
    let mut last_pct: u8 = 0;
    let res = render::run_ffmpeg(&plan, &part, &cancel, &mut |pct| {
        if pct != last_pct {
            last_pct = pct;
            eprint!("\r渲染 {pct}%");
        }
    });
    eprintln!();
    match res {
        Ok(()) => {}
        Err(e) => {
            eprintln!("渲染失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    }
    if let Err(e) = std::fs::rename(&part, &path) {
        eprintln!("重命名渲染产物失败：{e}");
        return ExitCode::from(EXIT_INTERNAL);
    }
    let (attribution_path, attribution_count, unknown_count, attribution_changed) =
        match write_attribution(src, timeline, &path) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
        };
    // D123：本次只写了 mp4，OTIO 产物若已存在是上次的，本次未更新。
    // 文件名与 core_compile::otio::EXPORT（build/export.otio）一致。
    note_stale_sibling(&path.with_file_name("export.otio"));
    let clips: usize = timeline
        .get("tracks")
        .and_then(|t| t.as_object())
        .map(|t| {
            t.values()
                .filter_map(|v| v.as_array())
                .map(|a| a.len())
                .sum()
        })
        .unwrap_or(0);
    if json {
        println!(
            "{}",
            json!({"status": "ok", "file": path.display().to_string(), "clips": clips, "duration_cs": duration_cs, "attribution": attribution_path.display().to_string(), "attribution_count": attribution_count, "unknown_count": unknown_count})
        );
    } else {
        println!(
            "写入 {}（{} 个片段，{}.{:02} 秒）",
            path.display(),
            clips,
            duration_cs / 100,
            duration_cs % 100
        );
        if attribution_changed {
            println!(
                "署名清单 {}（attribution {attribution_count} 条，来源不明 {unknown_count} 条）",
                attribution_path.display()
            );
        } else {
            println!(
                "署名清单 {} 未变（attribution {attribution_count} 条，来源不明 {unknown_count} 条）",
                attribution_path.display()
            );
        }
    }
    ExitCode::SUCCESS
}

fn export_cmd(
    dir: &Path,
    out: Option<&Path>,
    json: bool,
    exclude_unresolved: bool,
    mp4: bool,
) -> ExitCode {
    let src = match SourceSet::read_dir(dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取工程失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("clip")
        .to_string();
    match compile(&src) {
        Ok(build) => {
            // D27：出口检查只读 placeholders 表，编译成功后、写盘前拦。
            // 编不过的工程仍按既有口径报格式错误，不被本检查盖掉。
            if !exclude_unresolved {
                let gate = export_guard::gate(&src);
                if !matches!(gate, export_guard::ExportGate::Open) {
                    if json {
                        println!("{}", export_guard::gate_json(&gate).unwrap());
                    } else {
                        eprintln!("{}", export_guard::gate_text(&gate).unwrap());
                    }
                    return ExitCode::from(EXIT_CONFLICT);
                }
            }
            // 和 compile 一致：先把 build/ 写回，导出的 .otio 与 build/timeline.json
            // 永远是同一份编译结果，之后拿 timeline.json 校验 round-trip 才不会拿错版本。
            if let Err(e) = write_build(dir, &build.files) {
                eprintln!("写入 build/ 失败：{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
            let timeline: serde_json::Value = match build
                .files
                .get(core_compile::TIMELINE)
                .and_then(|b| serde_json::from_slice(b).ok())
            {
                Some(v) => v,
                None => {
                    eprintln!("编译结果里没有 {}", core_compile::TIMELINE);
                    return ExitCode::from(EXIT_INTERNAL);
                }
            };
            if mp4 {
                return export_mp4_cmd(dir, out, &src, &timeline, json);
            }
            let bytes = match core_compile::otio::export_bytes(&timeline, &name) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("导出 OTIO 失败：{e}");
                    return ExitCode::from(EXIT_INTERNAL);
                }
            };
            let path = match out {
                Some(p) => p.to_path_buf(),
                None => dir.join(core_compile::otio::EXPORT),
            };
            if let Some(parent) = path.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    eprintln!("创建目录失败：{e}");
                    return ExitCode::from(EXIT_INTERNAL);
                }
            }
            if let Err(e) = std::fs::write(&path, &bytes) {
                eprintln!("写入 {} 失败：{e}", path.display());
                return ExitCode::from(EXIT_INTERNAL);
            }
            // D116：署名清单与 .otio 同一次编译结果、同目录（--out 改路径时跟走）。
            // D123：本次只写了 OTIO，mp4 产物若已存在是上次 --mp4 的，本次未更新。
            let (attribution_path, attribution_count, unknown_count, attribution_changed) =
                match write_attribution(&src, &timeline, &path) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("{e}");
                        return ExitCode::from(EXIT_INTERNAL);
                    }
                };
            note_stale_sibling(&path.with_file_name(render::RENDER_FILE_NAME));
            let clips: usize = timeline
                .get("tracks")
                .and_then(|t| t.as_object())
                .map(|t| {
                    t.values()
                        .filter_map(|v| v.as_array())
                        .map(|a| a.len())
                        .sum()
                })
                .unwrap_or(0);
            if json {
                println!(
                    "{}",
                    json!({"status": "ok", "file": path.display().to_string(), "clips": clips, "attribution": attribution_path.display().to_string(), "attribution_count": attribution_count, "unknown_count": unknown_count})
                );
            } else {
                println!("写入 {}（{} 个片段）", path.display(), clips);
                if attribution_changed {
                    println!(
                        "署名清单 {}（attribution {attribution_count} 条，来源不明 {unknown_count} 条）",
                        attribution_path.display()
                    );
                } else {
                    println!(
                        "署名清单 {} 未变（attribution {attribution_count} 条，来源不明 {unknown_count} 条）",
                        attribution_path.display()
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(CompileError::Load(errs)) => {
            if json {
                let items: Vec<_> = errs
                    .0
                    .iter()
                    .map(
                        |e| json!({"file": e.file, "at": e.at, "message": e.message, "fix": e.fix}),
                    )
                    .collect();
                println!("{}", json!({"status": "format_error", "errors": items}));
            } else {
                eprint!("{errs}");
            }
            ExitCode::from(EXIT_FORMAT)
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(EXIT_INTERNAL)
        }
    }
}

fn resynth_cmd(dir: &Path, sentence: Option<&str>, dry_run: bool, json_out: bool) -> ExitCode {
    if dry_run {
        return match resynth::dry_run(dir, sentence) {
            Ok(v) => {
                if json_out {
                    println!("{v}");
                } else {
                    for s in v["sentences"].as_array().into_iter().flatten() {
                        println!(
                            "{}：{}（{} 字，约 {}）· {}",
                            s["id"].as_str().unwrap_or("?"),
                            s["voice_pack"].as_str().unwrap_or("?"),
                            s["words"].as_i64().unwrap_or(0),
                            s["est_dur_cs"]
                                .as_i64()
                                .map(|cs| format!("{}.{:02}s", cs / 100, cs % 100))
                                .unwrap_or_else(|| "时长未知".to_string()),
                            s["detail"].as_str().unwrap_or(""),
                        );
                    }
                    println!(
                        "共 {} 字，约 {}",
                        v["total_words"].as_i64().unwrap_or(0),
                        v["total_est_dur_cs"]
                            .as_i64()
                            .map(|cs| format!("{}.{:02}s", cs / 100, cs % 100))
                            .unwrap_or_else(|| "时长未知".to_string()),
                    );
                    println!(
                        "价格：{}",
                        v["note"]
                            .as_str()
                            .unwrap_or("MiMo 未公布单价，无法换算成人民币")
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(EXIT_INTERNAL)
            }
        };
    }
    // 人发起的重合成也是变更集（D-29）：先补缺的估算锁记录，再以人的身份提交
    let res = match change::resynth_as_human(dir, sentence, &resynth::real_synth) {
        Ok(v) => v,
        Err(r) => return change::reject_exit(&r, json_out),
    };
    let outcomes: Vec<serde_json::Value> = res["outcomes"].as_array().cloned().unwrap_or_default();
    let failed = outcomes.iter().filter(|o| o["status"] == "failed").count();
    // 重新求解，回显真实总长与状态（写回 build/，和 compile 一致）
    let src = match SourceSet::read_dir(dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取工程失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    let (total_cs, status) = match compile(&src) {
        Ok(out) => {
            let total: serde_json::Value = out
                .files
                .get(core_compile::REPORT)
                .and_then(|b| serde_json::from_slice(b).ok())
                .unwrap_or(serde_json::Value::Null);
            let secs = total["total"].as_i64().unwrap_or(0);
            let status = match out.status {
                Status::Ok => "ok",
                Status::Conflict => "conflict",
            };
            let total_cs =
                (secs * 100 + core_model::FLICKS_PER_SECOND / 2) / core_model::FLICKS_PER_SECOND;
            if let Err(e) = write_build(dir, &out.files) {
                eprintln!("写入 build/ 失败：{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
            (total_cs, status)
        }
        Err(e) => {
            eprintln!("重合成后重新求解失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    if json_out {
        println!(
            "{}",
            json!({
                "status": if failed == 0 { "ok" } else { "partial" },
                "outcomes": outcomes,
                "changeset": res["id"],
                "total_cs": total_cs,
                "solve_status": status,
            })
        );
    } else {
        for o in &outcomes {
            println!(
                "{} · {}",
                o["id"].as_str().unwrap_or("?"),
                o["detail"].as_str().unwrap_or("")
            );
        }
        if let Some(id) = res["id"].as_str() {
            println!("变更集 {id}（作者 human）");
        }
        println!(
            "重新求解：总长 {}.{:02}s · 状态 {status}",
            total_cs / 100,
            total_cs % 100
        );
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_INTERNAL)
    }
}

fn ingest_cmd(
    dir: &Path,
    files: &[PathBuf],
    opts: ingest::IngestOptions,
    json_out: bool,
) -> ExitCode {
    match ingest::run_ingest(dir, files, &opts) {
        Ok(summary) => {
            if json_out {
                println!("{summary}");
            } else {
                let reused = summary["reused"].as_array().map(|a| a.len()).unwrap_or(0);
                println!(
                    "入库完成：{} 个镜头、{} 个事件、{} 个标记、{} 段音乐（复用 {} 个文件）",
                    summary["shots"].as_u64().unwrap_or(0),
                    summary["events"].as_u64().unwrap_or(0),
                    summary["marks"].as_u64().unwrap_or(0),
                    summary["music"].as_u64().unwrap_or(0),
                    reused,
                );
                for w in summary["warnings"].as_array().into_iter().flatten() {
                    if let Some(w) = w.as_str() {
                        println!("警告：{w}");
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            // 现有惯例：用户给的东西有问题是格式错误（2），其余是内部错误（3）。
            // run_ingest 用 `输入错误：` 前缀区分这两类。
            if e.starts_with("输入错误：") {
                ExitCode::from(EXIT_FORMAT)
            } else {
                ExitCode::from(EXIT_INTERNAL)
            }
        }
    }
}

fn ingest_image_cmd(
    dir: &Path,
    files: &[PathBuf],
    opts: ingest::IngestOptions,
    json_out: bool,
) -> ExitCode {
    match ingest::run_ingest_images(dir, files, &opts) {
        Ok(summary) => {
            if json_out {
                println!("{summary}");
            } else {
                let n = summary["images"].as_array().map(|a| a.len()).unwrap_or(0);
                let reused = summary["reused"].as_array().map(|a| a.len()).unwrap_or(0);
                println!("图片入库完成：{n} 张（复用 {reused} 张）");
                for w in summary["warnings"].as_array().into_iter().flatten() {
                    if let Some(w) = w.as_str() {
                        println!("警告：{w}");
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            // 与 ingest_cmd 同款：`输入错误：` 前缀是格式错误（2），其余内部错误（3）。
            if e.starts_with("输入错误：") {
                ExitCode::from(EXIT_FORMAT)
            } else {
                ExitCode::from(EXIT_INTERNAL)
            }
        }
    }
}

fn embed_cmd(dir: &Path, force: bool, json_out: bool) -> ExitCode {
    match ingest::run_embed(dir, force) {
        Ok(summary) => {
            if json_out {
                println!("{summary}");
            } else {
                println!(
                    "向量回填完成：新增 {} 条、复用 {} 条、跳过 {} 个（无描述），模型 {}",
                    summary["embedded"].as_u64().unwrap_or(0),
                    summary["reused"].as_u64().unwrap_or(0),
                    summary["skipped"].as_u64().unwrap_or(0),
                    summary["model"].as_str().unwrap_or(""),
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            // 现有惯例：用户给的东西有问题是格式错误（2），其余是内部错误（3）。
            // run_embed 的缺密钥错误带 `输入错误：` 前缀（与 run_ingest 同一套区分）。
            if e.starts_with("输入错误：") {
                ExitCode::from(EXIT_FORMAT)
            } else {
                ExitCode::from(EXIT_INTERNAL)
            }
        }
    }
}

/// `clip collect` 的参数校验与分发（来源组合法见 `collect::CollectSource`）。
/// 平台推断：链接含 x.com/twitter.com → x，含 youtube.comyoutu.be → youtube；
/// 推断不出时必须用 `--platform` 指定（须是 D40 枚举值）。
#[allow(clippy::too_many_arguments)] // CLI 参数透传入口：拆参数 struct 是重构，不是修 lint。
fn collect_cmd(
    dir: &Path,
    from: &str,
    query: Option<&str>,
    kind: &str,
    genre: &str,
    mood: &str,
    duration: &str,
    url: Option<&str>,
    page_url: &str,
    platform: &str,
    limit: usize,
    opts: ingest::IngestOptions,
    json_out: bool,
) -> ExitCode {
    let source = match build_collect_source(
        from, query, kind, genre, mood, duration, url, page_url, platform, limit,
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(EXIT_FORMAT);
        }
    };
    match collect::run_collect(dir, &source, &opts) {
        Ok(summary) => {
            if json_out {
                println!("{}", json!({"status": "ok", "summary": summary}));
            } else {
                println!("{summary}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            if e.starts_with("缺 ") || e.starts_with("输入错误") {
                ExitCode::from(EXIT_FORMAT)
            } else {
                ExitCode::from(EXIT_INTERNAL)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)] // CLI 参数透传入口：与 collect_cmd 同款。
fn build_collect_source(
    from: &str,
    query: Option<&str>,
    kind: &str,
    genre: &str,
    mood: &str,
    duration: &str,
    url: Option<&str>,
    page_url: &str,
    platform: &str,
    limit: usize,
) -> Result<collect::CollectSource, String> {
    match from {
        "pixabay" => {
            let q = query
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "pixabay 收集须给 --query 搜索词".to_string())?;
            if !["image", "video", "music"].contains(&kind) {
                return Err(format!(
                    "Pixabay kind `{kind}` 不合法，应为 image / video / music"
                ));
            }
            Ok(collect::CollectSource::Pixabay {
                query: q.to_string(),
                kind: kind.to_string(),
                genre: genre.to_string(),
                mood: mood.to_string(),
                duration: duration.to_string(),
                limit,
            })
        }
        "openverse" => {
            let q = query
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "openverse 收集须给 --query 搜索词".to_string())?;
            Ok(collect::CollectSource::Openverse {
                query: q.to_string(),
                limit,
            })
        }
        "direct" | "ytdlp" => {
            let u = url
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("{from} 收集须给 --url 链接"))?;
            let plat = if !platform.is_empty() {
                platform.to_string()
            } else if u.contains("x.com") || u.contains("twitter.com") {
                "x".to_string()
            } else if u.contains("youtube.com") || u.contains("youtu.be") {
                "youtube".to_string()
            } else {
                return Err(
                    "链接来源平台推断不出，请用 --platform 指定（x / youtube / …，D40 枚举值）"
                        .to_string(),
                );
            };
            if from == "direct" {
                Ok(collect::CollectSource::Direct {
                    url: u.to_string(),
                    platform: plat,
                    page_url: page_url.to_string(),
                })
            } else {
                Ok(collect::CollectSource::YtDlp {
                    url: u.to_string(),
                    platform: plat,
                })
            }
        }
        other => Err(format!(
            "来源 `{other}` 不合法，应为 pixabay / openverse / direct / ytdlp"
        )),
    }
}

fn compile_cmd(dir: &Path, json: bool) -> ExitCode {
    let src = match SourceSet::read_dir(dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取工程失败：{e}");
            return ExitCode::from(EXIT_INTERNAL);
        }
    };
    match compile(&src) {
        Ok(out) => {
            if let Err(e) = write_build(dir, &out.files) {
                eprintln!("写入 build/ 失败：{e}");
                return ExitCode::from(EXIT_INTERNAL);
            }
            let (code, status) = match out.status {
                Status::Ok => (0, "ok"),
                Status::Conflict => (EXIT_CONFLICT, "conflict"),
            };
            if json {
                let files: Vec<&String> = out.files.keys().collect();
                println!("{}", json!({"status": status, "files": files}));
            } else {
                for f in out.files.keys() {
                    println!("写入 {}", dir.join(f).display());
                }
            }
            ExitCode::from(code)
        }
        Err(CompileError::Load(errs)) => {
            if json {
                let items: Vec<_> = errs
                    .0
                    .iter()
                    .map(
                        |e| json!({"file": e.file, "at": e.at, "message": e.message, "fix": e.fix}),
                    )
                    .collect();
                println!("{}", json!({"status": "format_error", "errors": items}));
            } else {
                eprint!("{errs}");
            }
            ExitCode::from(EXIT_FORMAT)
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(EXIT_INTERNAL)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_skeleton_compiles() {
        let mut src = SourceSet::default();
        for (name, text) in INIT_FILES {
            src.insert(name, (*text).to_string());
        }
        let out = compile(&src).expect("骨架必须能编译");
        assert_eq!(out.status, Status::Ok);
    }

    #[test]
    fn attribution_write_skipped_when_unchanged() {
        // D123：内容不变不重写（两次导出共用同一份清单），内容变了才写。
        let dir = std::env::temp_dir().join(format!("clip-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("attribution.txt");
        assert!(write_if_changed(&path, "清单 v1").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "清单 v1");
        assert!(
            !write_if_changed(&path, "清单 v1").unwrap(),
            "内容相同不重写"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "清单 v1");
        assert!(write_if_changed(&path, "清单 v2").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "清单 v2");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
