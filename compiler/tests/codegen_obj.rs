use std::path::PathBuf;
use std::process::Command;

fn compiler() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "aegis-codegen-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Host target triple, mirroring `codegen::target_triple` (the emitted object
/// format and ABI follow the host).
fn host_triple() -> &'static str {
    if cfg!(windows) {
        "x86_64-pc-windows-msvc"
    } else {
        "x86_64-unknown-linux-gnu"
    }
}

/// First two bytes of a host-native object: COFF x86-64 machine id on Windows,
/// the ELF magic `\x7fE` on Linux.
fn host_obj_magic() -> [u8; 2] {
    if cfg!(windows) {
        [0x64, 0x86]
    } else {
        [0x7f, 0x45]
    }
}

/// Compile `src` with `--ir` and return the pretty-printed module.
fn ir_for(label: &str, src: &str) -> String {
    let dir = temp_dir();
    let file = dir.join(format!("{}.aegis", label));
    std::fs::write(&file, src).unwrap();
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    String::from_utf8_lossy(&ir.stdout).to_string()
}

/// The single `define` block of `name`, without the functions around it.
fn fn_ir<'a>(text: &'a str, name: &str) -> &'a str {
    let at = text
        .find(&format!("@{}(", name))
        .unwrap_or_else(|| panic!("{} missing from IR:\n{}", name, text));
    let start = text[..at].rfind("define ").expect("define before function");
    match text[start..].find("\ndefine ") {
        Some(i) => &text[start..start + i + 1],
        None => &text[start..],
    }
}

#[test]
fn codegen_emits_demo_object_and_ir() {
    let demo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("examples")
        .join("demo.aegis");
    let out = temp_dir().join("demo.o");

    let ir = Command::new(compiler())
        .arg(&demo)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);

    // target triple follows the host for a well-defined per-target ABI
    assert!(
        text.contains(&format!("target triple = \"{}\"", host_triple())),
        "expected triple {}, got:\n{}",
        host_triple(),
        text
    );
    // methods + event + runtime hook are all present
    assert!(text.contains("aegis_BankAccount_deposit"));
    assert!(text.contains("aegis_Order_process_payment"));
    assert!(text.contains("aegis_event_OrderPaid"));
    // contracts lower to the runtime hook
    assert!(text.contains("aegis_assert_fail"));
    // ensures must snapshot old(self.balance)
    assert!(text.contains("old"));

    let bytes = std::fs::read(&out).expect("read object");
    assert!(bytes.len() > 100, "object unexpectedly small");
    // the file's magic bytes identify the host-native object format
    assert_eq!(&bytes[0..2], &host_obj_magic(), "not a host-native object");
}

#[test]
fn codegen_emits_list_abi_as_two_scalar_params() {
    let src = "struct S { x: Int }\nimpl S {\n  fn total(mut self, xs: List[Int]) -> Int { return xs.length() }\n}\n";
    let dir = temp_dir();
    let file = dir.join("listabi.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("listabi.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);

    // A List[T] crosses the C ABI as {i64 len, ptr handle}, NOT a by-value
    // { i64, ptr } aggregate (win64 passes >8-byte aggregates by reference).
    assert!(
        text.contains("define i64 @aegis_S_total(ptr %0, i64 %1, ptr %2)"),
        "expected split list ABI, got:\n{}",
        text
    );
    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &host_obj_magic(), "not a host-native object");
}

#[test]
fn codegen_emits_arc_retain_and_release() {
    let src = "struct S { x: Int }\nimpl S {\n  fn pair(mut self) -> Int {\n    let mut a = [1, 2, 3]\n    let b = a\n    a = b\n    return a[0]\n  }\n}\n";
    let dir = temp_dir();
    let file = dir.join("arc.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("arc.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);
    let fn_text = &text[text.find("aegis_S_pair").unwrap()..];

    // literal init owns (rc=1); `let b = a` retains; `a = b` retains the new
    // handle and releases the old one; exit releases both locals exactly once.
    assert!(fn_text.contains("call void @aegis_list_retain"), "missing retain: {fn_text}");
    assert!(fn_text.contains("call void @aegis_list_release"), "missing release: {fn_text}");

    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &host_obj_magic(), "not a host-native object");
}

#[test]
fn codegen_scopes_container_declared_inside_a_block() {
    let src = "struct App {}\nimpl App {\n  fn pick(self, k: Int) -> Str {\n    if k == 1 {\n      let mut m: Map[String, Int] = {}\n      m.insert(\"a\", 1)\n      return \"deep\"\n    }\n    return \"shallow\"\n  }\n}\n";
    let text = ir_for("arc_branch", src);
    let fn_text = fn_ir(&text, "aegis_App_pick");
    // The branch-local map is released on the branch that created it; the
    // fall-through return must not touch a slot its path never initialized.
    let releases = fn_text.matches("call void @aegis_map_release").count();
    assert_eq!(releases, 1, "expected one map release: {fn_text}");
}

#[test]
fn codegen_releases_block_local_container_at_block_exit() {
    let src = "struct App {}\nimpl App {\n  fn scope(self) -> Int {\n    if true {\n      let xs: List[Int] = [1, 2]\n      println(str(xs.length()))\n    }\n    return 0\n  }\n}\n";
    let text = ir_for("arc_block", src);
    let fn_text = fn_ir(&text, "aegis_App_scope");
    let releases = fn_text.matches("call void @aegis_list_release").count();
    assert_eq!(
        releases,
        1,
        "expected the block's list released at block exit: {fn_text}"
    );
}

#[test]
fn codegen_releases_loop_locals_on_break_and_fallthrough() {
    let src = "struct App {}\nimpl App {\n  fn spin(self) -> Int {\n    let mut n = 0\n    loop {\n      let xs: List[Int] = [1, 2]\n      n = n + xs.length()\n      if n > 4 {\n        break\n      }\n    }\n    return n\n  }\n}\n";
    let text = ir_for("arc_break", src);
    let fn_text = fn_ir(&text, "aegis_App_spin");
    let releases = fn_text.matches("call void @aegis_list_release").count();
    assert_eq!(
        releases,
        2,
        "expected one release on the break path and one at the body end: {fn_text}"
    );
}

#[test]
fn codegen_rejects_unknown_struct_type() {
    let src = "struct Foo { x: Int }\nimpl Foo {\n  fn f() -> MissingType { return 0 }\n}\n";
    let dir = temp_dir();
    let file = dir.join("bad.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("bad.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    // unknown types are caught in semantic analysis, not codegen
    assert!(!ir.status.success());
    let err = String::from_utf8_lossy(&ir.stderr);
    assert!(err.to_lowercase().contains("missingtype"), "got: {}", err);
}

#[test]
fn codegen_snapshots_extern_str_returns() {
    // I4: a `-> Str` extern result is a C `char*` that is at best transient
    // (only valid until the next call), so the compiler must route it through
    // aegis_str_from_cstr and the out-Str readback through the same copy.
    let src = "extern \"C\" fn c_make_msg(n: Int) -> Str\n\
               extern \"C\" fn c_get_err(out msg: Str) -> Int\n\
               extern \"C\" fn aegis_str_cstr(s: Str) -> Str\n\
               struct Suite { }\n\
               impl Suite {\n\
                 fn run(self, n: Int) -> Int {\n\
                   let a = c_make_msg(n)\n\
                   let rc = c_get_err(out msg)\n\
                   let owned = aegis_str_cstr(a)\n\
                   if a == owned && rc == 0 && msg.length() > 0 { return 1 }\n\
                   return 0\n\
                 }\n\
               }\n";
    let dir = temp_dir();
    let file = dir.join("cstr.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("cstr.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);
    // the return snapshot and the out-Str readback both call the marshaler
    let fn_text = &text[text.find("aegis_Suite_run").unwrap()..];
    assert!(
        fn_text.contains("call ptr @aegis_str_from_cstr"),
        "extern Str returns/readbacks must be copied:\n{}",
        fn_text
    );
    assert!(
        fn_text.contains("call ptr @aegis_str_cstr"),
        "declared aegis_str_cstr call missing:\n{}",
        fn_text
    );
    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &host_obj_magic(), "not a host-native object");
}

#[test]
fn codegen_snapshots_extern_c_callback_thunks() {
    // I5: an extern C callback param marshals each closure literal to a
    // generated C-ABI thunk (`aegis.cb.N`), registers its env against the
    // thunk, and the thunk recovers the env + fn from the registry on call.
    let src = "extern \"C\" fn cb_apply(f: fn(Int, Int) -> Int, a: Int, b: Int) -> Int\n\
               extern \"C\" fn cb_f64(f: fn(Float) -> Float, x: Float) -> Float\n\
               extern \"C\" fn cb_str_cb(f: fn(Str) -> Int, s: Str) -> Int\n\
               struct Suite { }\n\
               impl Suite {\n\
                 fn run(self) -> Int {\n\
                   let k = 100\n\
                   let a = cb_apply(|a, b: Int| a * k + b, 3, 4)\n\
                   let f = cb_f64(|x: Float| x * 2.0, 3.0)\n\
                   let n = cb_str_cb(|s: Str| s.length(), \"hey\")\n\
                   return a + n\n\
                 }\n\
               }\n";
    let dir = temp_dir();
    let file = dir.join("cbcall.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("cbcall.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--main")
        .arg("Suite::run")
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);
    // closure slots + thunks generated per callback site (definitions only)
    assert_eq!(
        text.matches("define i64 @aegis.lambda.").count(),
        3,
        "three closures:\n{}",
        text
    );
    assert_eq!(
        text.matches("call ptr @aegis_registry_get(ptr @aegis.cb.").count(),
        3,
        "three thunks, each self-identifying in the registry:\n{}",
        text
    );
    // each callback registers its env and passes the thunk address to C
    let fn_text = &text[text.find("aegis_Suite_run").unwrap()..];
    assert_eq!(
        fn_text.matches("call void @aegis_registry_set(").count(),
        3,
        "one registry_set per callback:\n{}",
        fn_text
    );
    // the thunk body recovers env + fn ptr via the registry
    let cb_text = &text[text.find("define i64 @aegis.cb.").unwrap()..];
    assert!(
        cb_text.contains("call ptr @aegis_registry_get(ptr @aegis.cb."),
        "thunk looks up its env in the registry:\n{}",
        cb_text
    );
    assert!(
        cb_text.contains("call i64 @aegis_env_get(ptr %cb.env, i64 0)"),
        "thunk loads the closure fn ptr from env slot 0:\n{}",
        cb_text
    );
    // float slot bitcast + Str snapshot (owned copy for the closure)
    let fcb_text = &text[text.find("define double @aegis.cb.").unwrap()..];
    assert!(
        fcb_text.contains("bitcast double %0 to i64"),
        "float slot marshaling:\n{}",
        fcb_text
    );
    assert!(
        text.contains("call ptr @aegis_str_from_cstr(ptr %0)"),
        "Str callback param snapshotted:\n{}",
        text
    );
    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &host_obj_magic(), "not a host-native object");
}

#[test]
fn codegen_snapshots_extern_struct_abi() {
    // I6: an `extern struct` is laid out by C, not the Aegis formatter, and it
    // crosses the extern boundary BY VALUE as a caller-passed aggregate. On
    // win64 (COFF) clang passes aggregates >8 bytes by reference, so the
    // candidate is a `ptr`; on SysV the aggregate is named (`%aegis.Point`),
    // and LLVM lowers it per the ABI. `out name: T` is a `ptr` on both, written
    // by the C callee. I9 adds struct returns: a small aggregate returns in
    // registers, a large one through a hidden struct-return pointer passed as
    // the first arg (declared `{}`-returning, like the existing void case).
    let src = "extern struct Point { x: Int, y: Int }\n\
               extern struct Box { origin: Point, w: Int, h: Int }\n\
               extern struct Node { data: Int, next: Handle[Node] }\n\
               extern \"C\" fn pnt_sum(a: Point, b: Point) -> Int\n\
               extern \"C\" fn box_area(b: Box) -> Int\n\
               extern \"C\" fn pnt_mul(out p: Point, k: Int) -> Empty\n\
               extern \"C\" fn node_scale(n: Node, k: Int) -> Int\n\
               extern \"C\" fn pnt_make(x: Int, y: Int) -> Point\n\
               extern \"C\" fn box_make(origin: Point, w: Int, h: Int) -> Box\n\
               struct Suite { }\n\
               impl Suite {\n\
                 fn run(self) -> Int {\n\
                   let a = Point { x: 3, y: 4 }\n\
                   let b = Point { x: 10, y: 20 }\n\
                   let s = pnt_sum(a, b)\n\
                   let mut c = Point { x: 1, y: 2 }\n\
                   c.x = 7\n\
                   pnt_mul(out p, 10)\n\
                   let n = Node { data: 5, next: null }\n\
                   let nn = Node { data: 9, next: null }\n\
                   let bx = Box { origin: Point { x: 1, y: 2 }, w: 10, h: 20 }\n\
                   let m = pnt_make(30, 4)\n\
                   let mb = box_make(m, 3, 4)\n\
                   return s + p.x + p.y + box_area(bx) + node_scale(n, 2) + node_scale(nn, 3) + m.x + mb.w\n\
                 }\n\
               }\n";
    let dir = temp_dir();
    let file = dir.join("cbabi.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("cbabi.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--main")
        .arg("Suite::run")
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);
    // the extern struct keeps the C layout: two i64s for Point
    assert!(
        text.contains("%aegis.Point = type { i64, i64 }"),
        "Point layout mismatch:\n{}",
        text
    );
    let byref = cfg!(windows);
    let pnt_sum_ty = if byref { "ptr, ptr" } else { "%aegis.Point, %aegis.Point" };
    assert!(
        text.contains(&format!("declare i64 @pnt_sum({pnt_sum_ty})")),
        "pnt_sum ABI mismatch:\n{}",
        text
    );
    // I9: box_area (32B) exceeds the SysV 16-byte memory threshold, so it
    // crosses as a typed `byval` pointer there; win64 passes >8B by reference.
    let box_area_ty = if byref { "ptr" } else { "ptr byval(%aegis.Box)" };
    assert!(
        text.contains(&format!("declare i64 @box_area({box_area_ty})")),
        "box_area ABI mismatch:\n{}",
        text
    );
    if !byref {
        assert!(
            text.contains("call i64 @box_area(ptr byval(%aegis.Box)"),
            "box_area call must pass a byval pointer:\n{}",
            text
        );
    }
    let node_scale_ty = if byref { "ptr, i64" } else { "%aegis.Node, i64" };
    assert!(
        text.contains(&format!("declare i64 @node_scale({node_scale_ty})")),
        "node_scale ABI mismatch:\n{}",
        text
    );
    assert!(
        text.contains("declare {} @pnt_mul(ptr, i64)"),
        "out param must stay a pointer:\n{}",
        text
    );
    // I9: pnt_make (16B) returns in registers on SysV (<=16) but via the hidden
    // struct-return pointer on win64 (>8).
    let pnt_make_decl = if byref {
        "declare {} @pnt_make(ptr, i64, i64)"
    } else {
        "declare %aegis.Point @pnt_make(i64, i64)"
    };
    assert!(text.contains(pnt_make_decl), "pnt_make return ABI mismatch:\n{}", text);
    // I9: box_make (32B) exceeds both thresholds, so it always uses the hidden
    // struct-return pointer (first arg), with `origin` by-ref on win64.
    let box_make_decl = if byref {
        "declare {} @box_make(ptr, ptr, i64, i64)"
    } else {
        "declare {} @box_make(ptr, %aegis.Point, i64, i64)"
    };
    assert!(text.contains(box_make_decl), "box_make return ABI mismatch:\n{}", text);
    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &host_obj_magic(), "not a host-native object");
}

#[test]
fn codegen_compiles_map_operations() {
    let src = "struct M { scores: Map[String, Int] }\nimpl M {\n  fn probe(mut self) -> Int {\n    let mut m = {\"a\": 10, \"b\": 20}\n    m.insert(\"c\", 30)\n    let hit = m.contains(\"b\")\n    if hit && m.length() == 3 {\n      return m[\"c\"] + m[\"a\"]\n    }\n    return 99\n  }\n}\n";
    let dir = temp_dir();
    let file = dir.join("maps.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("maps.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);
    // literal alloc + inserts + contains + length + index reads
    assert!(text.contains("call ptr @aegis_map_alloc(i64 2)"));
    assert!(text.contains("@aegis_map_set"));
    assert!(text.contains("@aegis_map_contains"));
    assert!(text.contains("@aegis_map_len"));
    assert!(text.contains("@aegis_map_get"));
    // owned map literal must be released at exit (one per return path)
    let fn_text = &text[text.find("aegis_M_probe").unwrap()..];
    let releases = fn_text.matches("call void @aegis_map_release").count();
    assert!(releases >= 1, "expected a map release: {fn_text}");

    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &host_obj_magic(), "not a host-native object");
}

const PIPELINE_SRC: &str = "struct Pip { ticks: Int }\n\
     impl Pip {\n  fn run(self) -> Int {\n    emit Start(1)\n\
     \n    on Start(n: Int) {\n      emit Step(n + 1)\n    }\n\
     \n    on Step(total: Int) {\n      emit Done(total * 10)\n    }\n\
     \n    on Done(code: Int) {\n      let seen = code\n    }\n\
     \n    return 0\n  }\n}\n";

fn compile_src(name: &str, src: &str, extra: &[&str]) -> (bool, String, String) {
    let dir = temp_dir();
    let file = dir.join(name);
    std::fs::write(&file, src).unwrap();
    let out = dir.join(format!("{}.o", name));
    let res = Command::new(compiler())
        .arg(&file)
        .args(extra)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    (
        res.status.success(),
        String::from_utf8_lossy(&res.stdout).to_string(),
        String::from_utf8_lossy(&res.stderr).to_string(),
    )
}

#[test]
fn codegen_generates_event_loop_entry_point_with_main() {
    let (ok, text, err) = compile_src("loop_main.aegis", PIPELINE_SRC, &["--main", "Pip::run"]);
    assert!(ok, "compiler failed: {}{}", err, text);

    // entry point: seed call, then drain the queue
    assert!(text.contains("define i32 @aegis_main()"), "no aegis_main:\n{}", text);
    assert!(text.contains("declare void @aegis_event_register(i64, ptr)"));
    assert!(text.contains("declare void @aegis_event_loop()"));
    assert!(text.contains("call i64 @aegis_Pip_run(ptr"), "seed call missing");

    // `emit` enqueues a slot-encoded payload instead of calling the handler;
    // the second slot is the actor target, -1 for plain emits.
    assert!(
        text.contains("call void @aegis_event_enqueue(i64 1, i64 -1, i64 1,"),
        "seed emit did not enqueue Start(1):\n{}",
        text
    );

    // one shim per queueable event, each unpacking slots into the handler
    for name in ["Start", "Step", "Done"] {
        assert!(
            text.contains(&format!("define void @aegis_shim_{}()", name)),
            "missing shim for {}",
            name
        );
    }
    assert!(text.contains("call i64 @aegis_event_arg(i64 0)"));
    assert!(text.contains("call void @aegis_event_register(i64 1, ptr @aegis_shim_Start)"));
    assert!(text.contains("call void @aegis_event_loop()"));
}

#[test]
fn codegen_keeps_emit_synchronous_without_main() {
    let (ok, text, err) = compile_src("loop_sync.aegis", PIPELINE_SRC, &[]);
    assert!(ok, "compiler failed: {}{}", err, text);
    // direct call into the handler, no queue and no entry point
    assert!(
        text.contains("call void @aegis_event_Start(i64 1)"),
        "sync emit missing:\n{}",
        text
    );
    assert!(!text.contains("aegis_event_enqueue"), "emit queued without --main");
    assert!(!text.contains("aegis_main"), "entry point generated without --main");
    assert!(!text.contains("aegis_shim_"), "shims generated without --main");
}

#[test]
fn codegen_rejects_unqueueable_async_payload() {
    let src = "struct Pip { ticks: Int }\n\
         impl Pip {\n  fn run(self) -> Int {\n    let xs = [1, 2]\n    emit Batch(xs)\n\
         \n    on Batch(items: List[Int]) {\n      let n = items.length()\n    }\n\
         \n    return 0\n  }\n}\n";
    let (ok, out, err) = compile_src("loop_bad_payload.aegis", src, &["--main", "Pip::run"]);
    assert!(!ok, "a List payload must not be queueable");
    let combined = format!("{}{}", err, out);
    assert!(
        combined.contains("cannot be queued"),
        "expected a queueability error, got: {}",
        combined
    );
}

#[test]
fn codegen_rejects_main_with_extra_params() {
    let src =
        "struct Pip { ticks: Int }\nimpl Pip {\n  fn run(self, n: Int) -> Int {\n    return n\n  }\n}\n";
    let (ok, out, err) = compile_src("loop_bad_main.aegis", src, &["--main", "Pip::run"]);
    assert!(!ok, "an entry point must build its own instance");
    let combined = format!("{}{}", err, out);
    assert!(
        combined.contains("must take only `self`"),
        "expected an entry-point arity error, got: {}",
        combined
    );
}


#[test]
fn codegen_lowers_io_builtins() {
    let src = "struct S { }\nimpl S { fn f(mut self) {\n  println(42)\n  print(\"hi\")\n  let s = str(7) + \"x\"\n  println(s)\n} }";
    let dir = temp_dir();
    let file = dir.join("io.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("io.o");
    let run = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        run.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let text = String::from_utf8_lossy(&run.stdout);

    // print/println lower to the aegis_print_* runtime hooks
    assert!(text.contains("call void @aegis_print_int"), "{}", text);
    assert!(text.contains("call void @aegis_print_str"), "{}", text);
    // str(Int) lowers to aegis_str_of_int, concat to aegis_str_cat
    assert!(text.contains("aegis_str_of_int"), "{}", text);
    assert!(text.contains("aegis_str_cat"), "{}", text);

    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &host_obj_magic());
}


#[test]
fn short_circuit_and_ops_lower_to_branches() {
    let src = "struct S { }\nimpl S { fn f(mut self) -> Bool {\n  let x = 0\n  return x != 0 || x < 5\n} }";
    let dir = temp_dir();
    let file = dir.join("sc.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("sc.o");
    let run = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(run.status.success(), "compiler failed: {}", String::from_utf8_lossy(&run.stderr));
    let text = String::from_utf8_lossy(&run.stdout);
    // short-circuit: a rhs block + phi join, NOT a flat bitwise and
    assert!(text.contains("sc.rhs"), "expected short-circuit rhs block:\n{}", text);
    assert!(text.contains("sc.join"), "expected short-circuit join phi:\n{}", text);
    assert!(text.contains("phi i1"), "expected i1 phi at join:\n{}", text);
    assert!(text.contains("sc.not"), "expected invert for &&/|| decision:\n{}", text);
}

#[test]
fn borrowed_container_local_skips_arc_in_loop() {
    let ir = ir_for(
        "borrow_loop",
        "struct B { }\nimpl B {\n  fn sum(self, xs: List[Int], n: Int) -> Int {\n    let mut acc = 0\n    loop i in 0..n {\n      let alias = xs\n      acc = acc + alias.length()\n    }\n    return acc\n  }\n}",
    );
    let body = fn_ir(&ir, "aegis_B_sum");
    assert!(!body.contains("aegis_list_retain"), "borrowed alias must not retain:\n{}", body);
    assert!(!body.contains("aegis_list_release"), "borrowed alias must not release:\n{}", body);
}

#[test]
fn escaping_container_local_keeps_arc() {
    let ir = ir_for(
        "escape_loop",
        "struct B { }\nimpl B {\n  fn pick(self, xs: List[Int]) -> List[Int] {\n    let alias = xs\n    return alias\n  }\n}",
    );
    let body = fn_ir(&ir, "aegis_B_pick");
    assert!(body.contains("aegis_list_retain"), "escaping alias must retain:\n{}", body);
}

/// An empty container literal takes its slot kinds from the annotation, so
/// the runtime can release stored elements (LSan can only see this on Linux).
#[test]
fn annotated_empty_map_sets_slot_kinds() {
    let ir = ir_for(
        "empty_map_kinds",
        "struct B { }\nimpl B {\n  fn f(self) -> Int {\n    let mut m: Map[Str, List[Int]] = {}\n    m.insert(\"k\", [1])\n    return m.length()\n  }\n}",
    );
    let body = fn_ir(&ir, "aegis_B_f");
    assert!(
        body.contains("aegis_map_set_kind") && body.contains("i64 3, i64 1"),
        "empty map literal must take kinds from its annotation:\n{}",
        body
    );
}

/// S8 probe: inside a loop body, the only ARC ops are the ones the
/// per-iteration ownership truly needs - a read-only alias takes none, a
/// fresh per-iteration list is released exactly once.
#[test]
fn loop_body_arc_is_minimal() {
    let ir = ir_for(
        "loop_arc_probe",
        "struct B { }\nimpl B {\n  fn probe(self, xs: List[Int], n: Int) -> Int {\n    let mut acc = 0\n    loop i in 0..n {\n      let alias = xs\n      let fresh = [i]\n      acc = acc + alias.length() + fresh.length()\n    }\n    return acc\n  }\n}",
    );
    let body = fn_ir(&ir, "aegis_B_probe");
    assert_eq!(
        body.matches("call void @aegis_list_retain").count(),
        0,
        "a read-only alias must not retain inside the loop:\n{}",
        body
    );
    assert_eq!(
        body.matches("call void @aegis_list_release").count(),
        1,
        "only the fresh per-iteration list is released:\n{}",
        body
    );
}
