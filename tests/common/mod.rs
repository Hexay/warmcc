//! A throwaway project that is compiled through warmcc and by plain clang++, to compare the two.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub struct Project {
    pub dir: PathBuf,
    pub flags: Vec<&'static str>,
    pub includes: &'static str,
    pub max_gb: &'static str,
    pub deps: &'static [&'static str],
}

impl Project {
    pub fn new(name: &str, flags: &[&'static str], header: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("warmcc-e2e-{}-{name}", std::process::id()));
        fs::create_dir_all(dir.join("sub dir")).unwrap();
        // Clang reports real paths; the temporary directory is a symlink on macOS.
        let dir = dir.canonicalize().unwrap();
        let includes = "#include \"h.h\"\n#include <vector>";
        let p = Self { dir, flags: flags.to_vec(), includes, max_gb: "10", deps: &["-MD"] };
        p.write("sub dir/h.h", header);
        p
    }

    pub fn write(&self, name: &str, text: &str) {
        let path = self.dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        // The cache ignores headers modified after a build starts, so step past the clock's granularity.
        sleep(Duration::from_millis(20));
    }

    pub fn body(&self, body: &str) {
        self.write("sub dir/a.cc", &format!("{}\n{body}\n", self.includes));
    }

    pub fn command(&self, launcher: Option<&str>, object: &str) -> Output {
        let mut argv: Vec<&str> = launcher.into_iter().chain(["clang++"]).collect();
        // For example to test with another standard library.
        let extra = std::env::var("WARMCC_TEST_FLAGS").unwrap_or_default();
        argv.extend(extra.split_whitespace());
        argv.extend(&self.flags);
        argv.extend(self.deps);
        let depfile = format!("{object}.d");
        argv.extend(["-MT", "x.o", "-MF", &depfile, "-o", object, "-c", "sub dir/a.cc"]);
        Command::new(argv[0])
            .args(&argv[1..])
            .current_dir(&self.dir)
            .env("WARMCC_DIR", self.dir.join("cache"))
            .env("WARMCC_LOG", self.dir.join("log"))
            .env("WARMCC_MAX_GB", self.max_gb)
            .output()
            .unwrap()
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.dir.join("log")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    /// Compiles through warmcc and returns (decision, reason, output).
    pub fn warmcc(&self) -> (String, String, Output) {
        let out = self.command(Some(env!("CARGO_BIN_EXE_warmcc")), "w.o");
        let log = self.log();
        let line = log.iter().rev().find(|l| !l.starts_with("build")).unwrap();
        let f: Vec<_> = line.split('\t').collect();
        (f[0].to_owned(), f[2].to_owned(), out)
    }

    pub fn wait_for_builds(&self, n: usize) -> String {
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            let builds: Vec<_> = self.log().into_iter().filter(|l| l.starts_with("build")).collect();
            if builds.len() >= n {
                return builds[n - 1].split('\t').nth(2).unwrap().to_owned();
            }
            assert!(Instant::now() < deadline, "background build never finished");
            sleep(Duration::from_millis(50));
        }
    }

    pub fn finished_build(&self) -> Option<String> {
        self.log().into_iter().find(|l| l.starts_with("build"))
    }

    /// Compile, edit, compile: leaves a finished background build behind.
    pub fn warm_up(&self) {
        self.warm_up_expecting("done");
    }

    pub fn warm_up_expecting(&self, outcome: &str) {
        self.body("int first;");
        assert_eq!(self.warmcc().1, "cold", "{:?}", self.dir);
        self.body("int second;");
        assert_eq!(self.warmcc().1, "cold, warming", "{:?}", self.dir);
        assert_eq!(self.wait_for_builds(1), outcome, "{:?}", self.dir);
    }

    pub fn assert_same_object(&self) {
        assert!(self.command(None, "p.o").status.success());
        assert!(self.read("w.o") == self.read("p.o"), "objects differ: {:?}", self.dir);
    }

    pub fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.dir.join(name)).unwrap()
    }

    /// Compiles `body` warm, and by plain clang, and expects everything to match.
    pub fn assert_warm_and_same(&self, body: &str) {
        self.body(body);
        let (what, why, warm) = self.warmcc();
        assert_eq!(what, "warm", "{why}: {:?}", self.dir);
        let plain = self.command(None, "p.o");
        let text = |o: &Output| (o.status.code(), String::from_utf8_lossy(&o.stderr).into_owned());
        assert_eq!(text(&warm), text(&plain));
        assert!(self.read("w.o") == self.read("p.o"), "objects differ: {:?}", self.dir);
        assert!(self.read("w.o.d") == self.read("p.o.d"), "depfiles differ: {:?}", self.dir);
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

pub const HEADER: &str = "#pragma once\n#include <string>\ninline int f() { return 1; }\nstatic int from_header;\n";

/// A project whose source includes only `h.h`.
pub fn project(name: &str, flags: &[&'static str], header: &str) -> Project {
    let mut p = Project::new(name, flags, header);
    p.includes = "#include \"h.h\"";
    p
}

/// Compiles `body` and expects what plain clang gives, by a normal compile for this reason.
pub fn assert_plain_and_same(p: &Project, body: &str, reason: &str) {
    p.body(body);
    let (_, why, ours) = p.warmcc();
    assert_eq!(why, reason, "{:?}", p.dir);
    let clangs = p.command(None, "p.o");
    assert_eq!((ours.status.code(), ours.stderr), (clangs.status.code(), clangs.stderr));
    if ours.status.success() {
        assert!(p.read("w.o") == p.read("p.o") && p.read("w.o.d") == p.read("p.o.d"), "{:?}", p.dir);
    }
}
