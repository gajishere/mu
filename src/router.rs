//! Deterministic model router: which kind of model should answer a message, and which
//! capabilities the task is likely to need. Pure rules, no I/O. Not wired into the app yet.
//!
//! **A [`RouteDecision`] is advice only. It never grants a tool or a permission.** What an
//! agent may do is still decided by the approval policy; listing `shell` or `git` here
//! only says the task will probably ask for it.

// Nothing in the app calls this yet.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Weakest to strongest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Fast,
    LocalAgent,
    Advanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    SmallTalk,
    Question,
    Writing,
    Explore,
    Edit,
    Debug,
    Build,
    Review,
    Research,
    Operations,
    Other,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Code,
    Chat,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Privacy {
    #[default]
    CloudAllowed,
    LocalOnly,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quota {
    #[default]
    None,
    Low,
    Exhausted,
}

/// A model the user picked themselves. The router never replaces it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pin {
    pub model: String,
    pub tier: Option<Tier>,
    pub cloud: bool,
}

/// One model that could be used. Several entries may share a tier (one per cloud provider);
/// earlier entries are preferred.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierInfo {
    pub tier: Tier,
    pub cloud: bool,
    /// Cloud provider name, matched against [`RouteRequest::quota`].
    pub provider: Option<String>,
    pub tools: bool,
    pub vision: bool,
    pub context_window: u32,
    pub ready: bool,
}

/// The task the session is in the middle of.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Task {
    pub tier: Tier,
    /// True once the router has moved this task to another tier by itself.
    pub changed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RouteRequest {
    pub message: String,
    /// Earlier user messages, oldest first. Short ones are enough.
    pub recent: Vec<String>,
    pub has_attachments: bool,
    pub has_images: bool,
    pub project_open: bool,
    pub mode: Mode,
    /// Plan or read-only mode.
    pub read_only: bool,
    pub pin: Option<Pin>,
    pub privacy: Privacy,
    pub context_tokens: u32,
    pub tiers: Vec<TierInfo>,
    /// Quota pressure per cloud provider; a provider that is not listed has none.
    pub quota: Vec<(String, Quota)>,
    pub task: Option<Task>,
    /// The last turn of this task failed (error, gave up, checks did not pass).
    pub last_turn_failed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteDecision {
    pub intent: Intent,
    /// What this message alone calls for, before stickiness and availability.
    pub needed_tier: Tier,
    /// The tier to use. `None` means no listed model fits; the reasons say why.
    pub recommended_tier: Option<Tier>,
    /// Set when the user picked a model: use it, the rest is information.
    pub pinned_model: Option<String>,
    pub reasoning: Effort,
    pub capabilities: Vec<String>,
    /// 0..1, how sure the rules are about `needed_tier`.
    pub confidence: f32,
    pub requires_verification: bool,
    /// Something hard to undo, here or in the message this one follows. A plain push is not.
    pub risky: bool,
    /// The caller said the last turn failed.
    pub last_turn_failed: bool,
    /// The message leans on the one before it ("yes, do it").
    #[serde(default)]
    pub follow_up: bool,
    /// The work calls for a cloud model but local only is on.
    pub needs_cloud: bool,
    /// The router moved the current task to another tier.
    pub tier_changed: bool,
    /// A new task started: the caller should forget the previous [`Task`].
    pub new_task: bool,
    /// Plain sentences that can be shown to the user.
    pub reasons: Vec<String>,
}

// ---------------------------------------------------------------------------
// Capability registry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolInfo {
    pub id: String,
    pub description: String,
    /// Words or phrases that name the capability outright.
    pub keywords: Vec<String>,
    pub examples: Vec<String>,
}

/// Always offered, whatever the text says: reading and searching, editing, and the shell.
pub const CORE_CAPABILITIES: [&str; 3] = ["repository_search", "file_edit", "shell"];

/// id, description, comma separated keywords, `|` separated example phrases.
const REGISTRY: &[(&str, &str, &str, &str)] = &[
    (
        "repository_search",
        "read and search files and code in the open project",
        "find,search,where is,where are,grep,look for,look at,read,open the file,list the,show me,which file,cari,carikan,di mana,dimana,baca,lihat,periksa",
        "find where the login is handled|show me the config file|cari fungsi yang menghitung total",
    ),
    (
        "file_edit",
        "change, create and fix code and files",
        "fix,edit,change,rename,add,update,remove,delete,replace,implement,refactor,write a function,create a file,ubah,ganti,perbaiki,betulkan,tambah,tambahkan,hapus,buatkan,bikin",
        "fix the typo in the header|add a field to the form|ganti warna tombol",
    ),
    (
        "shell",
        "run commands, builds, tests, scripts and servers in a terminal",
        "run,build,compile,test,tests,install,terminal,command,script,npm,cargo,pip,server,jalankan,pasang,tes",
        "run the tests|install the dependencies|jalankan servernya",
    ),
    (
        "git",
        "commits, branches, diffs, merges, pushes and pull requests",
        "git,commit,commits,branch,merge,rebase,push,pull request,diff,checkout,revert,cherry pick,stash,cabang",
        "commit my changes|what changed since yesterday|buat cabang baru",
    ),
    (
        "browser",
        "open and use web pages, click through a site, check a page looks right",
        "browser,website,web page,webpage,localhost,click through,log in to,chrome,screenshot of the page,halaman web,situs,peramban",
        "open localhost and check the page|fill in the signup form on the site",
    ),
    (
        "computer",
        "control desktop apps and windows on this computer",
        "my screen,desktop app,the window,notepad,excel app,photoshop,click the button in,open the app,control my,whatsapp,file explorer,layar,aplikasi desktop,komputer saya",
        "open notepad and type this|click save in the photo app",
    ),
    (
        "web_research",
        "search the internet for current information, documentation, prices and news",
        "search the web,google,look up,latest,newest,current price,harga terbaru,news,research,online,on the internet,documentation for,compare prices,cari di internet,cari di google,terbaru,berita",
        "what is the latest version of that library|cari berita terbaru tentang ini",
    ),
    (
        "image_generation",
        "generate or edit pictures, logos, icons and illustrations",
        "generate an image,generate a picture,make a logo,logo,illustration,draw me,poster,an icon for,wallpaper,thumbnail,buatkan gambar,bikin gambar,gambarkan",
        "make a logo for my coffee shop|buatkan gambar kucing",
    ),
    (
        "documents",
        "read and write documents, reports, PDF, Word and slides",
        "document,pdf,docx,word file,report,slides,presentation,proposal,readme,dokumen,laporan,presentasi,surat",
        "summarize this pdf|tulis laporan bulanan",
    ),
    (
        "spreadsheets",
        "read and change spreadsheets, CSV, tables, formulas and charts",
        "spreadsheet,excel,csv,xlsx,sheet,pivot,formula,column,rows,tabel,kolom,rumus",
        "add a total column to the sheet|hitung rata rata dari file csv",
    ),
    (
        "delegation",
        "hand parts of the work to other agents working in parallel",
        "in parallel,subagents,sub agents,delegate,workers,multiple agents,spawn agents,several agents,agen,secara paralel,bagi tugas",
        "use three agents in parallel|bagi tugas ke beberapa agen",
    ),
    (
        "mu_control",
        "control mu itself: sessions, settings, theme, schedules, models",
        "mu settings,new session,this session,theme,dark mode,light mode,schedule,remind me,switch model,change the model,notification,sesi baru,pengaturan mu,tema,jadwalkan,ingatkan",
        "open a new session|switch to dark mode|ingatkan saya jam lima",
    ),
];

pub fn default_registry() -> &'static [ToolInfo] {
    static REGISTRY_DATA: OnceLock<Vec<ToolInfo>> = OnceLock::new();
    REGISTRY_DATA.get_or_init(|| {
        let list = |s: &str, sep: char| s.split(sep).map(str::to_string).collect();
        REGISTRY
            .iter()
            .map(|(id, description, keywords, examples)| ToolInfo {
                id: id.to_string(),
                description: description.to_string(),
                keywords: list(keywords, ','),
                examples: list(examples, '|'),
            })
            .collect()
    })
}

const STOPWORDS: &str = " a an the to of in on at for and or is are be it this that these my me i you we can could please with from into what how do does did so if not no yes yang di ke dari dan atau ini itu saya aku kamu kita apa bisa tolong dong ya untuk dengan ada ";

fn terms(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .filter(|w| w.len() > 1 && !STOPWORDS.contains(&format!(" {w} ")))
}

/// Capabilities the text points at, best first. Keyword and phrase hits count most;
/// BM25 over each entry's description and examples adds the rest.
fn matched_capabilities(norm: &str, registry: &[ToolInfo]) -> Vec<String> {
    let docs: Vec<String> = registry
        .iter()
        .map(|t| normalize(&format!("{} {}", t.description, t.examples.join(" "))))
        .collect();
    let lengths: Vec<f32> = docs.iter().map(|d| terms(d).count() as f32).collect();
    let average = lengths.iter().sum::<f32>() / lengths.len().max(1) as f32;
    let mut query: Vec<&str> = terms(norm).take(200).collect();
    query.sort_unstable();
    query.dedup();

    let mut scores = vec![0.0f32; registry.len()];
    for term in query {
        let padded = format!(" {term} ");
        let counts: Vec<f32> = docs
            .iter()
            .map(|d| d.matches(&padded).count() as f32)
            .collect();
        let holding = counts.iter().filter(|c| **c > 0.0).count() as f32;
        if holding == 0.0 {
            continue;
        }
        let idf = ((registry.len() as f32 - holding + 0.5) / (holding + 0.5) + 1.0).ln();
        for (i, tf) in counts.iter().enumerate() {
            let norm_len = 1.2 * (0.25 + 0.75 * lengths[i] / average);
            scores[i] += idf * tf * 2.2 / (tf + norm_len);
        }
    }

    let mut ranked: Vec<(f32, &str)> = Vec::new();
    for (i, tool) in registry.iter().enumerate() {
        let hits = tool
            .keywords
            .iter()
            .filter(|k| norm.contains(&format!(" {k} ")))
            .count();
        // BM25 alone has to be strong: one shared word is not a need.
        if hits > 0 || scores[i] >= 4.0 {
            ranked.push((hits as f32 * 4.0 + scores[i], &tool.id));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked.into_iter().map(|(_, id)| id.to_string()).collect()
}

/// Ranked capability ids for a piece of text. Core tools that did not rank are appended,
/// so a caller that trims its tool list with this never hides them.
pub fn suggest_capabilities(text: &str, registry: &[ToolInfo]) -> Vec<String> {
    let mut ids = matched_capabilities(&normalize(&clip(text)), registry);
    for core in CORE_CAPABILITIES {
        if registry.iter().any(|t| t.id == core) && !ids.iter().any(|id| id == core) {
            ids.push(core.to_string());
        }
    }
    ids
}

// ---------------------------------------------------------------------------
// Reading the message
// ---------------------------------------------------------------------------

/// Long pastes: the start and the end carry the request.
// ponytail: words in the middle of a very long paste are not seen; long messages go to
// the strongest tier anyway unless they end in a plain question.
fn clip(text: &str) -> std::borrow::Cow<'_, str> {
    const HALF: usize = 4000;
    if text.len() <= HALF * 2 {
        return text.into();
    }
    let mut head = HALF;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - HALF;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}\n{}", &text[..head], &text[tail..]).into()
}

/// Lowercase words separated and surrounded by single spaces, so `contains(" x y ")`
/// matches whole words only.
pub(crate) fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push(' ');
    for c in text.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if c != '\'' && c != '’' && !out.ends_with(' ') {
            out.push(' ');
        }
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

pub(crate) fn first_of<'a>(norm: &str, list: &'a str) -> Option<&'a str> {
    list.split(',').find(|p| norm.contains(&format!(" {p} ")))
}

fn starts_with_any(norm: &str, list: &str) -> bool {
    list.split(',')
        .any(|p| norm[1..].starts_with(&format!("{p} ")))
}

/// Actions that are expensive or impossible to undo.
const CONSEQUENTIAL: &str = "deploy,deploys,deployed,deploying,deployment,delete,deletes,deleting,deleted,drop table,drop the,drop database,wipe,purge,erase,truncate,payment,payments,checkout flow,billing,refund,refunds,charge,charges,migration,migrations,migrate,production,prod,push,pushing,force push,release,publish,go live,rm rf,reset hard,overwrite,password,passwords,credential,credentials,secret,secrets,api key,api keys,send the email,send an email,send it to,customers,customer data,hapus,hapuskan,hapusin,menghapus,dihapus,kosongkan,bayar,pembayaran,tagihan,migrasi,produksi,rilis,terbitkan,publikasikan,kirim email,kirim ke,kata sandi,pelanggan";

/// Work that needs more than a small model.
const HARD: &str = "refactor,refactoring,architecture,architect,redesign,design,from scratch,implement,build me,build a,build an,integrate,integration,across,entire,whole,every file,all files,all the,everywhere,root cause,why,intermittent,intermittently,sometimes,randomly,race condition,deadlock,memory leak,leak,leaking,crash,crashes,crashed,crashing,segfault,freezes,hangs,corrupted,performance,slow,slower,optimize,optimise,security,vulnerability,vulnerabilities,injection,audit,review,investigate,debug,figure out,not working,doesnt work,still broken,broken,end to end,set up,setup,pipeline,offline,authentication,auth,concurrency,upgrade,rewrite,everything,website,web app,an app,mobile app,new feature,feature,system,dashboard,game,backend,plan,strategy,kenapa,mengapa,bangun,rancang,merancang,desain ulang,arsitektur,seluruh,semua file,semuanya,keamanan,lambat,lemot,optimalkan,selidiki,telusuri,kadang,tiba tiba,integrasikan,rombak,tinjau,aplikasi,sistem,fitur,rusak,error,eror,gagal,tidak jalan,ga jalan,gak jalan,nggak jalan,tidak bisa,ga bisa,gak bisa,rencana";

/// Bounded things a local agent with tools can do.
const SMALL_ACTION: &str = "find,search,look for,look at,open,show,read,list,check,rename,add,change,update,edit,remove,replace,fix,run,rerun,commit,summarize,summarise,count,create,make,move,sort,start,stop,set,toggle,switch,sum,format,install,merge,revert,git status,git log,git diff,what changed,turn on,turn off,remind,schedule,cari,carikan,buka,tampilkan,lihat,cek,periksa,ganti,ubah,tambah,tambahkan,perbaiki,betulkan,jalankan,ringkas,rangkum,buat,buatkan,bikin,hitung,pindahkan,urutkan,gabungkan,pasang,atur,ingatkan,jadwalkan,nyalakan,matikan";

/// Words that tie a message to the user's own files or app.
const PROJECT_REF: &str = "this file,the file,this function,the function,this class,this code,the code,codebase,repo,repository,this project,the project,component,module,the tests,the test,readme,config,branch,folder,the button,the page,the form,the header,the footer,our,my app,my project,my code,file ini,fungsi ini,kode ini,kodenya,filenya,proyek,project ini,folder ini,tombol,halaman";

/// Things in a project; they count as a reference to it when one is open.
const PROJECT_NOUNS: &str = "file,files,page,button,title,header,footer,folder,function,class,method,variable,imports,line,label,text,color,colors,halaman,tombol,judul,fungsi,warna,berkas";

const SMALLTALK: &str = "hi,hii,hello,hey,yo,halo,hai,pagi,siang,sore,malam,selamat pagi,selamat siang,selamat malam,good morning,good evening,good night,how are you,apa kabar,thanks,thank you,thx,ty,makasih,terima kasih,mantap,gimana kabar,gimana kabarnya,whats up,yo whats up,nice,cool,great,awesome,ok,okay,oke,sip,lol,haha,wkwk,who are you,kamu siapa,bye,see you";

/// Openers of questions answered from general knowledge.
const KNOWLEDGE: &str = "capital of,what is,what are,whats,what does,what do,whats the difference,what is the difference,difference between,how do you say,how to say,how many,how much is,how does,who is,who was,when is,when was,why is the,why do,why does a,can you explain,explain,define,meaning of,give me a,give me an,give me some,suggest a,suggest some,recommend a,is it,is there a,apa itu,apa sih,apa arti,apa artinya,apa bedanya,apa beda,bedanya,jelaskan,jelasin,siapa,kapan,berapa,bagaimana cara,gimana cara,kasih contoh,berikan contoh,arti kata,sebutkan,apakah";

/// Work on text the user pasted; no tools needed.
const TEXT_TASK: &str = "translate,translation,terjemahkan,terjemahin,in english,in indonesian,ke bahasa,bahasa inggris,grammar,spelling,rephrase,reword,paraphrase,proofread,in one line,in one sentence,satu kalimat,this sentence,this paragraph,kalimat ini,paragraf ini,tata bahasa,parafrase,sound more polite,more formal,lebih sopan,lebih formal,caption";

const FOLLOW_UP: &str = "it,that,this,those,them,these,again,also,too,now,then,instead,same,continue,go on,do it,go ahead,yes,yep,lanjut,lanjutkan,teruskan,itu,ini,tadi,lagi,juga,yang tadi,sekalian,gas,iya";

/// How and why: about the world only when nothing in it points at something of the user's.
const EXPLAIN: &str = "why,kenapa,mengapa,how do,how does,gimana cara kerja,bagaimana cara kerja";
/// The user, mu, or something seen or said before.
const POINTS: &str = "i,im,my,me,mine,you,your,we,us,our,they,them,their,he,she,it,its,this,that,these,those,here,aku,saya,gue,gw,ku,kamu,lu,lo,anda,kita,kami,dia,mereka,ini,itu,tuh,tadi,barusan,gini,gitu,begini,begitu,sini,situ,sana";
/// Words of something that went wrong.
const WRONG: &str = "slow,slower,slowly,lambat,lemot,lama,berat,banget,lag,ngelag,hilang,missing,gone,disappear,disappears,disappearing,disappeared,blank,kosong,empty,red,merah,white,putih,hang,hangs,freeze,freezes,stuck,flicker,flickers,flickering,kedip,berkedip,wrong,salah,aneh,weird,broken,break,breaks,fail,fails,failed,failing,crash,crashes,error,errors,eror,bug,gagal,rusak,mati,macet,timeout,refused,denied,rejected,dobel,double,duplicate,not,no,never,always,still,keeps,stopped,stops,did,cant,cannot,wont,doesnt,dont,isnt,arent,didnt,tidak,tak,ga,gak,nggak,ngga,enggak,engga,belum,masih,selalu,terus,malah,kok,jadi,jalan,ditolak,terpotong,beda,zero,nol,minus,long,taking,growing,upside";
/// Parts of an app or a computer: "why" about one is a fault to look at, and in a project it may be that one.
const THINGS: &str = "app,apps,aplikasi,ui,ux,login,logout,page,halaman,screen,layar,button,tombol,menu,window,jendela,build,builds,test,tests,tes,server,database,db,api,website,site,situs,web,code,kode,file,files,folder,repo,branch,project,proyek,docs,readme,ci,pr,deploy,pipeline,query,request,response,endpoint,script,function,fungsi,component,komponen,header,footer,sidebar,modal,form,table,tabel,log,logs,output,program,laptop,komputer,computer,pc,hp,phone,wifi,internet,git,commit,merge,npm,cargo,docker,container,port,config,setting,settings,mu,agent,worker,model,session,chat,dashboard,download,upload,install,update,loading,startup,checkout,cart,keranjang,payment,email,notification,animation,scroll,layout,style,css,theme,search,user,users";
/// With a project open these may be its own too.
const IN_PROJECT: &str = "the,data,order,orders,pesanan,stok,stock,harga,price,total,item,product,produk,export,import,filter,chart,grafik,date,tanggal";

/// With a project open any noun may be its own: "why" and "how do" need something of the world.
// ponytail: a short list, so most world questions asked in a project stay work; add subjects as they show up.
const WORLD: &str = "sky,sea,ocean,rain,snow,clouds,sun,moon,stars,earth,planet,planets,space,water,ice,fire,wind,weather,seasons,leaves,trees,plants,flowers,animals,cat,cats,dog,dogs,bird,birds,fish,insects,humans,brain,blood,dream,vaccine,vaccines,virus,viruses,disease,medicine,gravity,electricity,magnets,plane,planes,fridge,volcanoes,earthquakes,rainbow,thunder,lightning,langit,laut,hujan,salju,awan,matahari,bulan,bintang,bumi,angkasa,air,es,angin,cuaca,musim,daun,pohon,tumbuhan,bunga,hewan,binatang,kucing,anjing,burung,ikan,serangga,manusia,otak,darah,mimpi,vaksin,penyakit,obat,gravitasi,listrik,magnet,pesawat,kulkas,gunung,gempa,pelangi,petir";

/// Indonesian puts "my", "its" and "the" at the end of the word.
fn tied(word: &str) -> bool {
    word.len() >= 5 && (word.ends_with("nya") || word.ends_with("ku"))
}

/// What follows "apa itu".
fn asked_about(norm: &str) -> Option<&str> {
    norm.strip_prefix(" apa itu").or_else(|| norm.strip_prefix(" apa sih itu")).filter(|r| r.starts_with(' '))
}

/// Whether that names its own subject, not something seen or said before.
fn names_a_subject(rest: &str) -> bool {
    rest.split_whitespace().next().is_some_and(|first| !["yang", "di"].contains(&first) && !POINTS.split(',').any(|p| p == first))
        && !rest.split_whitespace().any(tied)
}

fn points_at_something(norm: &str, in_project: bool) -> bool {
    let says = |list| first_of(norm, list).is_some();
    let hard = || HARD.split(',').any(|h| !matches!(h, "why" | "kenapa" | "mengapa") && norm.contains(&format!(" {h} ")));
    norm.split_whitespace().count() < 3
        || norm.split_whitespace().any(tied)
        || says(POINTS)
        || says(WRONG)
        || ((says("why,kenapa,mengapa") || in_project) && (says(THINGS) || hard()))
        || (in_project && !says(WORLD) && (says("why,kenapa,mengapa") || norm.starts_with(" how do ") || says(IN_PROJECT)))
}

struct Reading {
    intent: Intent,
    tier: Tier,
    confidence: f32,
    consequential: bool,
    risky: bool,
    follow_up: bool,
    needs_tools: bool,
    capabilities: Vec<String>,
    reason: String,
}

fn looks_like_stack_trace(lower: &str) -> bool {
    const MARKS: [&str; 11] = [
        "traceback (most recent call last)",
        "panicked at",
        "error[e",
        "exception in thread",
        "unhandled exception",
        "segmentation fault",
        "typeerror:",
        "referenceerror:",
        "nullpointerexception",
        "stack trace",
        "uncaught ",
    ];
    MARKS.iter().any(|m| lower.contains(m))
        || lower
            .lines()
            .filter(|l| l.trim_start().starts_with("at ") && l.contains(':'))
            .count()
            >= 2
}

fn has_file_path(lower: &str) -> bool {
    const EXTENSIONS: &str = " rs py ts js tsx jsx json toml md css html go java kt dart yaml yml txt csv xlsx docx pdf sql sh ps1 cpp c h php rb swift vue ";
    lower.split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        word.rsplit_once('.')
            .is_some_and(|(stem, ext)| !stem.is_empty() && EXTENSIONS.contains(&format!(" {ext} ")))
    })
}

fn is_multi_step(lower: &str, norm: &str) -> bool {
    let numbered = lower
        .lines()
        .filter(|l| {
            let l = l.trim_start();
            l.starts_with("- ")
                || l.split_once(['.', ')'])
                    .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .count();
    let chained = first_of(
        norm,
        "and then,after that,then,afterwards,setelah itu,habis itu,lalu,kemudian,terus",
    )
    .is_some();
    let actions = SMALL_ACTION
        .split(',')
        .filter(|a| norm.contains(&format!(" {a} ")))
        .count();
    numbered >= 3 || (chained && actions >= 2)
}

/// What one message calls for, without session history or availability.
fn read_message(message: &str, req: &RouteRequest) -> Reading {
    let text = clip(message.trim());
    let lower = text.to_lowercase();
    let norm = normalize(&text);
    let words = norm.split_whitespace().count();
    let in_project = req.project_open && req.mode == Mode::Code;
    let project_ref = has_file_path(&lower)
        || first_of(&norm, PROJECT_REF).is_some()
        || (in_project && first_of(&norm, PROJECT_NOUNS).is_some());
    let mut capabilities = matched_capabilities(&norm, default_registry());
    if has_file_path(&lower) && !capabilities.iter().any(|c| c == "repository_search") {
        capabilities.push("repository_search".into());
    }
    // "apa itu docker": that "itu" is part of the asking.
    let own = asked_about(&norm).filter(|rest| names_a_subject(rest)).unwrap_or(&norm);
    let follow_up = words <= 12 && first_of(own, FOLLOW_UP).is_some();
    let trace = looks_like_stack_trace(&lower);
    let hard = first_of(&norm, HARD);
    let action = first_of(&norm, SMALL_ACTION);
    let text_task = first_of(&norm, TEXT_TASK).is_some() && !has_file_path(&lower);

    // The last sentence, so a long story that ends in a plain question stays a question.
    let last_sentence = lower
        .trim_end_matches(['?', '.', '!', ' '])
        .rsplit(['?', '.', '!', '\n'])
        .next()
        .unwrap_or("");
    let last = normalize(last_sentence);
    let explains = (first_of(&norm, "why,kenapa,mengapa,cara kerja").is_some()
        || starts_with_any(&norm, "how do,how does"))
        && !starts_with_any(&norm, "how do you say,how do you spell,how do you pronounce");
    let knowledge = !project_ref
        && (starts_with_any(&norm, KNOWLEDGE)
            || (explains && starts_with_any(&norm, EXPLAIN))
            || (lower.ends_with('?')
                && last.split_whitespace().count() <= 16
                && first_of(&last, KNOWLEDGE).is_some()))
        && !(explains && points_at_something(own, in_project))
        && asked_about(&norm).is_none_or(names_a_subject);

    // "What is a database migration?" talks about an action without asking for it.
    let definition = knowledge
        && words <= 20
        && starts_with_any(
            &norm,
            "what is,what are,whats,what does,difference between,apa itu,apa sih,apa arti,apa artinya,apa bedanya,apa beda",
        )
        && first_of(&norm, "my,our,and then,saya,kita,kami").is_none()
        && lower.matches(['.', ';', '\n']).count() == 0;
    let risky = first_of(&norm, CONSEQUENTIAL).filter(|_| !definition && !text_task);

    // Capabilities only a strong model handles well.
    let heavy = capabilities.iter().find(|c| {
        matches!(
            c.as_str(),
            "web_research" | "computer" | "browser" | "delegation" | "image_generation"
        )
    });

    let smalltalk = words <= 8
        && (starts_with_any(&norm, SMALLTALK) || SMALLTALK.split(',').any(|p| norm.trim() == p))
        && action.is_none()
        && hard.is_none();

    let reading = |intent, tier, confidence, reason: String| Reading {
        intent,
        tier,
        confidence,
        consequential: risky.is_some(),
        risky: risky.is_some()
            && CONSEQUENTIAL
                .split(',')
                .filter(|w| !matches!(*w, "push" | "pushing"))
                .chain(["force", "forced", "paksa", "push f"])
                .any(|w| norm.contains(&format!(" {w} "))),
        follow_up,
        needs_tools: false,
        capabilities: Vec::new(),
        reason,
    };
    let with_tools = |mut r: Reading| {
        r.capabilities = capabilities.clone();
        r.needs_tools = !r.capabilities.is_empty();
        r
    };

    if words == 0 && !req.has_images && !req.has_attachments {
        return reading(
            Intent::Other,
            Tier::Advanced,
            0.2,
            "The message has no words to go by, so the strongest model is the safe choice.".into(),
        );
    }
    if let Some(word) = risky {
        return with_tools(reading(
            Intent::Operations,
            Tier::Advanced,
            0.9,
            format!(
                "It mentions \"{word}\", which can be hard to undo, so it gets the strongest model and a check."
            ),
        ));
    }
    if trace {
        return with_tools(reading(
            Intent::Debug,
            Tier::Advanced,
            0.85,
            "It contains an error trace to get to the bottom of.".into(),
        ));
    }
    if smalltalk {
        return reading(
            Intent::SmallTalk,
            Tier::Fast,
            0.95,
            "It is small talk, which a fast model answers well.".into(),
        );
    }
    if text_task && hard.is_none_or(|h| matches!(h, "error" | "eror" | "plan" | "rencana")) {
        return reading(
            Intent::Writing,
            Tier::Fast,
            0.85,
            "It is a small piece of text work that needs no tools.".into(),
        );
    }
    if let Some(cap) = heavy {
        let intent = if cap == "web_research" {
            Intent::Research
        } else {
            Intent::Other
        };
        return with_tools(reading(
            intent,
            Tier::Advanced,
            0.75,
            format!(
                "It needs {}, which works best with the strongest model.",
                cap.replace('_', " ")
            ),
        ));
    }
    if knowledge && !is_multi_step(&lower, &norm) {
        // "How does X work" is general; "explain why our build is slow" is not.
        let deep = first_of(
            &norm,
            "in detail,in depth,trade offs,tradeoffs,compare,architecture,arsitektur,step by step,secara rinci,secara detail",
        );
        return if deep.is_some() || words > 120 {
            reading(
                Intent::Question,
                Tier::Advanced,
                0.6,
                "It asks for a deep or detailed explanation.".into(),
            )
        } else {
            reading(
                Intent::Question,
                Tier::Fast,
                0.8,
                "It is a general question that needs no tools.".into(),
            )
        };
    }
    if let Some(word) = hard {
        let intent = match word {
            "review" | "audit" | "tinjau" => Intent::Review,
            "why" | "crash" | "crashes" | "crashed" | "crashing" | "debug" | "not working"
            | "doesnt work" | "broken" | "still broken" | "error" | "eror" | "gagal" | "kenapa"
            | "rusak" => Intent::Debug,
            _ => Intent::Build,
        };
        return with_tools(reading(
            intent,
            Tier::Advanced,
            0.75,
            format!("\"{word}\" points to work that takes real thought."),
        ));
    }
    if is_multi_step(&lower, &norm) {
        return with_tools(reading(
            Intent::Build,
            Tier::Advanced,
            0.7,
            "It asks for several steps in a row.".into(),
        ));
    }
    if words > 60 {
        return with_tools(reading(
            Intent::Other,
            Tier::Advanced,
            0.6,
            "It is a long request with several things to keep track of.".into(),
        ));
    }
    let lookup = in_project && capabilities.iter().any(|c| c == "repository_search");
    let project_question = (project_ref || lookup)
        && starts_with_any(
            &norm,
            "what,where,which,does,is there,how many,explain,apa,di mana,dimana,yang mana,jelaskan,jelasin,berapa",
        );
    if project_question {
        return with_tools(reading(
            Intent::Explore,
            Tier::LocalAgent,
            0.7,
            "It is a question about your files, which a local agent can look up.".into(),
        ));
    }
    // A bounded action on something named: a file, a part of the project, or a known capability.
    let named = project_ref || capabilities.iter().any(|c| c != "file_edit");
    if action.is_some() && words <= 30 && named {
        let edits = capabilities.iter().any(|c| c == "file_edit");
        let mut r = with_tools(reading(
            if edits { Intent::Edit } else { Intent::Explore },
            Tier::LocalAgent,
            0.7,
            "It is a small, clear task a local agent can do.".into(),
        ));
        r.needs_tools = true;
        return r;
    }
    with_tools(reading(
        Intent::Other,
        Tier::Advanced,
        0.35,
        "It is not clearly simple, so the strongest model is the safe choice.".into(),
    ))
}

// ---------------------------------------------------------------------------
// Routing
// ---------------------------------------------------------------------------

fn tier_name(tier: Tier) -> &'static str {
    match tier {
        Tier::Fast => "fast local model",
        Tier::LocalAgent => "local agent model",
        Tier::Advanced => "advanced model",
    }
}

fn usable(t: &TierInfo, req: &RouteRequest, needs_tools: bool) -> bool {
    let quota_out = t.cloud
        && req.quota.iter().any(|(provider, q)| {
            *q == Quota::Exhausted && t.provider.as_deref() == Some(provider.as_str())
        });
    t.ready
        && (!needs_tools || t.tools)
        && (!req.has_images || t.vision)
        && req.context_tokens <= t.context_window
        && !quota_out
}

pub fn route(req: &RouteRequest) -> RouteDecision {
    let mut read = read_message(&req.message, req);
    let mut reasons = vec![std::mem::take(&mut read.reason)];

    // "yes, do it" means what came before it.
    if read.follow_up
        && let Some(previous) = req.recent.last()
    {
        let before = read_message(previous, req);
        // The risk carries over even when this message already gets the strong model.
        read.consequential |= before.consequential;
        read.risky |= before.risky;
        if before.tier > read.tier {
            read.tier = before.tier;
            read.needs_tools |= before.needs_tools;
            for c in before.capabilities {
                if !read.capabilities.contains(&c) {
                    read.capabilities.push(c);
                }
            }
            reasons.push("It follows on from your earlier message, which needs more.".into());
        }
    }

    // A picture or file with anything more than a simple question is not a simple job.
    if (req.has_images || req.has_attachments) && read.tier == Tier::LocalAgent {
        read.tier = Tier::Advanced;
        read.confidence = 0.6;
        reasons.push("It comes with files or pictures to work from.".into());
    }
    // Coding work in an open project needs the core tools even when no word names them.
    if req.project_open && req.mode == Mode::Code && read.tier != Tier::Fast {
        let core: &[&str] = match read.intent {
            Intent::Debug | Intent::Build | Intent::Edit | Intent::Review | Intent::Other => {
                &CORE_CAPABILITIES
            }
            Intent::Operations => &["repository_search", "shell"],
            _ => &["repository_search"],
        };
        for c in core {
            if !read.capabilities.iter().any(|have| have == c) {
                read.capabilities.push(c.to_string());
                read.needs_tools = true;
            }
        }
    }
    if req.read_only {
        read.capabilities.retain(|c| c != "file_edit");
    }

    let needed = read.tier;
    let mut tier = needed;
    let (mut tier_changed, mut new_task) = (false, false);
    match req.task {
        Some(task) => {
            let fresh_start = needed == Tier::Fast
                && matches!(read.intent, Intent::Question | Intent::Writing)
                && !read.follow_up
                && !req.last_turn_failed;
            if fresh_start {
                new_task = true;
                if task.tier != needed {
                    reasons
                        .push("This is a new, simple task, so a lighter model is enough.".into());
                }
            } else {
                let target = if req.last_turn_failed && task.tier < Tier::Advanced {
                    Tier::Advanced
                } else {
                    needed
                };
                tier = task.tier;
                if target > task.tier {
                    if task.changed {
                        reasons.push(
                            "This may need a stronger model, but the model already changed once in this task. Switch it yourself if you like."
                                .into(),
                        );
                    } else {
                        tier = target;
                        tier_changed = true;
                        reasons.push(if req.last_turn_failed {
                            "The last attempt did not work, so a stronger model takes over.".into()
                        } else {
                            "The task got harder, so a stronger model takes over.".into()
                        });
                    }
                } else if needed < task.tier {
                    reasons.push("It stays on the same model for the rest of this task.".into());
                }
            }
        }
        None if req.last_turn_failed && tier < Tier::Advanced => {
            tier = Tier::Advanced;
            reasons.push("The last attempt did not work, so a stronger model is suggested.".into());
        }
        None => {}
    }

    let local_only = req.privacy == Privacy::LocalOnly;
    let mut needs_cloud = false;
    let recommended = if let Some(pin) = &req.pin {
        reasons.push(format!("You picked {}, so it is used.", pin.model));
        if local_only && pin.cloud {
            reasons.push(
                "That model runs in the cloud although local only is on; your pick is not changed."
                    .into(),
            );
        }
        tier_changed = false;
        pin.tier
    } else {
        let order: &[Tier] = match tier {
            Tier::Fast => &[Tier::Fast, Tier::LocalAgent, Tier::Advanced],
            Tier::LocalAgent => &[Tier::LocalAgent, Tier::Advanced, Tier::Fast],
            Tier::Advanced => &[Tier::Advanced, Tier::LocalAgent],
        };
        let chosen = order.iter().find_map(|want| {
            req.tiers.iter().find(|t| {
                t.tier == *want && !(local_only && t.cloud) && usable(t, req, read.needs_tools)
            })
        });
        needs_cloud =
            local_only && tier == Tier::Advanced && chosen.is_none_or(|c| c.tier != Tier::Advanced);
        if needs_cloud {
            reasons.push("This looks like work for a cloud model, but local only is on.".into());
        }
        match chosen {
            Some(c) => {
                if c.tier != tier {
                    reasons.push(format!(
                        "The {} is not available for this, so the {} is suggested.",
                        tier_name(tier),
                        tier_name(c.tier)
                    ));
                }
                if c.cloud
                    && req
                        .quota
                        .iter()
                        .any(|(p, q)| *q == Quota::Low && c.provider.as_deref() == Some(p.as_str()))
                {
                    reasons.push("Your cloud usage limit is running low.".into());
                }
            }
            None => {
                reasons.push(
                    "No available model fits this: check that one is ready and has the tools, picture support and room it needs."
                        .into(),
                );
                if local_only
                    && !needs_cloud
                    && req
                        .tiers
                        .iter()
                        .any(|t| t.cloud && usable(t, req, read.needs_tools))
                {
                    needs_cloud = true;
                    reasons.push("Only a cloud model could do it, and local only is on.".into());
                }
            }
        }
        chosen.map(|c| c.tier)
    };

    let reasoning = match tier {
        Tier::Fast => Effort::Low,
        Tier::LocalAgent => Effort::Medium,
        Tier::Advanced
            if read.consequential
                || matches!(read.intent, Intent::Debug | Intent::Build | Intent::Review) =>
        {
            Effort::High
        }
        Tier::Advanced => Effort::Medium,
    };
    let requires_verification = read.consequential
        || read.capabilities.iter().any(|c| c == "file_edit")
        || recommended.is_some_and(|r| r < needed);

    RouteDecision {
        intent: read.intent,
        needed_tier: needed,
        recommended_tier: recommended,
        pinned_model: req.pin.as_ref().map(|p| p.model.clone()),
        reasoning,
        capabilities: read.capabilities,
        confidence: read.confidence,
        requires_verification,
        risky: read.risky,
        last_turn_failed: req.last_turn_failed,
        follow_up: read.follow_up,
        needs_cloud,
        tier_changed,
        new_task,
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn tiers() -> Vec<TierInfo> {
        let info = |tier, cloud: bool, tools, vision, context_window| TierInfo {
            tier,
            cloud,
            provider: cloud.then(|| "claude".to_string()),
            tools,
            vision,
            context_window,
            ready: true,
        };
        vec![
            info(Tier::Fast, false, false, false, 8_000),
            info(Tier::LocalAgent, false, true, false, 32_000),
            info(Tier::Advanced, true, true, true, 200_000),
        ]
    }

    fn ask(message: &str) -> RouteRequest {
        RouteRequest {
            message: message.into(),
            project_open: true,
            tiers: tiers(),
            ..Default::default()
        }
    }

    fn tier_of(message: &str) -> Option<Tier> {
        route(&ask(message)).recommended_tier
    }

    #[test]
    fn simple_small_and_consequential_messages() {
        assert_eq!(tier_of("hi there"), Some(Tier::Fast));
        assert_eq!(tier_of("what is a closure?"), Some(Tier::Fast));
        assert_eq!(
            tier_of("rename this function to total"),
            Some(Tier::LocalAgent)
        );
        let risky = route(&ask("just rename the production database"));
        assert_eq!(risky.recommended_tier, Some(Tier::Advanced));
        assert!(risky.requires_verification);
        assert_eq!(tier_of("hapus semua data pelanggan"), Some(Tier::Advanced));
    }

    #[test]
    fn unsure_means_advanced() {
        let d = route(&ask("the thing with the numbers"));
        assert_eq!(d.recommended_tier, Some(Tier::Advanced));
        assert!(d.confidence < 0.5);
        assert_eq!(tier_of(""), Some(Tier::Advanced));
    }

    #[test]
    fn a_pin_is_never_replaced() {
        let mut req = ask("deploy to production");
        req.pin = Some(Pin {
            model: "tiny".into(),
            tier: Some(Tier::Fast),
            cloud: false,
        });
        req.task = Some(Task {
            tier: Tier::Fast,
            changed: false,
        });
        req.last_turn_failed = true;
        let d = route(&req);
        assert_eq!(d.pinned_model.as_deref(), Some("tiny"));
        assert_eq!(d.recommended_tier, Some(Tier::Fast));
        assert!(!d.tier_changed);
    }

    #[test]
    fn local_only_never_suggests_cloud_and_says_so() {
        let mut req = ask("deploy to production");
        req.privacy = Privacy::LocalOnly;
        let d = route(&req);
        assert_eq!(d.recommended_tier, Some(Tier::LocalAgent));
        assert!(d.needs_cloud);
        assert!(d.reasons.iter().any(|r| r.contains("local only")));

        req.tiers.retain(|t| t.cloud);
        let d = route(&req);
        assert_eq!(d.recommended_tier, None);
        assert!(d.needs_cloud);

        let mut req = ask("hello");
        req.privacy = Privacy::LocalOnly;
        req.tiers.retain(|t| t.cloud);
        let d = route(&req);
        assert_eq!(d.recommended_tier, None);
        assert!(d.needs_cloud && d.reasons.iter().any(|r| r.contains("local only")));
    }

    #[test]
    fn a_tier_without_the_capability_or_room_is_skipped() {
        // The fast model has no tools.
        let mut req = ask("rename this function");
        req.tiers.remove(1);
        assert_eq!(route(&req).recommended_tier, Some(Tier::Advanced));

        let mut req = ask("what is a closure?");
        req.has_images = true;
        assert_eq!(route(&req).recommended_tier, Some(Tier::Advanced));
        req.privacy = Privacy::LocalOnly;
        let d = route(&req);
        assert_eq!(d.recommended_tier, None);
        assert!(d.reasons.iter().any(|r| r.contains("No available model")));

        let mut req = ask("what is a closure?");
        req.context_tokens = 20_000;
        assert_eq!(route(&req).recommended_tier, Some(Tier::LocalAgent));
        req.context_tokens = 900_000;
        assert_eq!(route(&req).recommended_tier, None);

        let mut req = ask("hello");
        req.tiers.iter_mut().for_each(|t| t.ready = false);
        assert_eq!(route(&req).recommended_tier, None);
    }

    #[test]
    fn exhausted_quota_skips_that_provider() {
        let mut req = ask("deploy to production");
        req.quota = vec![("claude".into(), Quota::Exhausted)];
        let d = route(&req);
        assert_eq!(d.recommended_tier, Some(Tier::LocalAgent));
        assert!(d.requires_verification);
        let mut other = req.tiers[2].clone();
        other.provider = Some("codex".into());
        req.tiers.push(other);
        assert_eq!(route(&req).recommended_tier, Some(Tier::Advanced));
    }

    #[test]
    fn stickiness_and_escalation() {
        let on = |message: &str, tier, changed, failed| {
            let mut req = ask(message);
            req.task = Some(Task { tier, changed });
            req.last_turn_failed = failed;
            route(&req)
        };
        // Keeps the tier during a task.
        let d = on("now rename that one too", Tier::Advanced, false, false);
        assert_eq!(d.recommended_tier, Some(Tier::Advanced));
        assert!(!d.new_task && !d.tier_changed);
        assert_eq!(
            on("thanks", Tier::Advanced, false, false).recommended_tier,
            Some(Tier::Advanced)
        );
        // Goes up on harder work and on a failed local attempt.
        let d = on(
            "now refactor the whole module",
            Tier::LocalAgent,
            false,
            false,
        );
        assert_eq!(d.recommended_tier, Some(Tier::Advanced));
        assert!(d.tier_changed);
        let d = on("try again", Tier::LocalAgent, false, true);
        assert_eq!(d.recommended_tier, Some(Tier::Advanced));
        assert!(d.tier_changed);
        // Only once per task.
        let d = on("try again", Tier::LocalAgent, true, true);
        assert_eq!(d.recommended_tier, Some(Tier::LocalAgent));
        assert!(!d.tier_changed);
        // Down only for a clearly new, simple task.
        let d = on("what is the capital of Japan?", Tier::Advanced, true, false);
        assert_eq!(d.recommended_tier, Some(Tier::Fast));
        assert!(d.new_task);
    }

    #[test]
    fn a_follow_up_keeps_the_weight_of_what_came_before() {
        let mut req = ask("yes do it");
        req.recent = vec!["should we deploy the new version?".into()];
        let d = route(&req);
        assert_eq!(d.recommended_tier, Some(Tier::Advanced));
        assert!(d.requires_verification);
    }

    #[test]
    fn capabilities_are_ranked_and_core_tools_stay() {
        let ids = suggest_capabilities("make a logo for my shop", default_registry());
        assert_eq!(ids[0], "image_generation");
        for core in CORE_CAPABILITIES {
            assert!(ids.iter().any(|i| i == core), "{core} is missing");
        }
        assert_eq!(
            suggest_capabilities("", default_registry()),
            CORE_CAPABILITIES
        );
    }

    #[test]
    fn the_datasets_are_well_formed() {
        let load = |name: &str| -> Vec<serde_json::Value> {
            let path = format!(
                "{}/tools/local-eval/data/{name}",
                env!("CARGO_MANIFEST_DIR")
            );
            std::fs::read_to_string(path)
                .expect("dataset")
                .lines()
                .map(|l| serde_json::from_str(l).expect("a JSON line"))
                .collect()
        };
        let known: Vec<&str> = default_registry().iter().map(|t| t.id.as_str()).collect();
        for (name, least, list) in [
            ("routing.v1.jsonl", 220, "capabilities"),
            ("tools.v1.jsonl", 120, "required"),
        ] {
            let rows = load(name);
            assert!(rows.len() >= least, "{name}: {}", rows.len());
            let (mut ids, mut texts) = (HashSet::new(), HashSet::new());
            let mut test = 0;
            for row in &rows {
                let id = row["id"].as_str().expect("id");
                assert!(ids.insert(id), "{name}: {id} twice");
                // Unique after normalising, so no test text is also a dev text.
                let text = normalize(row["text"].as_str().expect("text"));
                assert!(texts.insert(text), "{name}: {id} repeats a text");
                assert!(
                    ["en", "id"].contains(&row["lang"].as_str().expect("lang")),
                    "{id}"
                );
                match row["split"].as_str() {
                    Some("test") => test += 1,
                    Some("dev") => {}
                    other => panic!("{id}: split {other:?}"),
                }
                for cap in row[list].as_array().expect("capability list") {
                    assert!(known.contains(&cap.as_str().expect("id")), "{id}: {cap}");
                }
                if list == "capabilities" {
                    let tier = |v: &serde_json::Value| {
                        serde_json::from_value::<Tier>(v.clone()).expect("tier")
                    };
                    let expected = tier(&row["expected"]);
                    let fine: Vec<Tier> = row["acceptable"]
                        .as_array()
                        .expect("acceptable")
                        .iter()
                        .map(tier)
                        .collect();
                    assert!(fine.contains(&expected), "{id}");
                    assert!(
                        row["context"].is_object() && row["note"].is_string(),
                        "{id}"
                    );
                }
            }
            let share = test as f32 / rows.len() as f32;
            assert!((0.35..0.45).contains(&share), "{name}: test share {share}");
        }
    }

    #[test]
    fn routing_is_fast() {
        let long = "please look at the parser and tell me what is going on here ".repeat(2_000);
        for (message, limit_ms) in [("rename this function to total", 5), (long.as_str(), 50)] {
            let req = ask(message);
            route(&req);
            let start = std::time::Instant::now();
            for _ in 0..50 {
                std::hint::black_box(route(&req));
            }
            let each = start.elapsed() / 50;
            assert!(each.as_millis() < limit_ms, "{each:?} per route");
        }
    }
}
