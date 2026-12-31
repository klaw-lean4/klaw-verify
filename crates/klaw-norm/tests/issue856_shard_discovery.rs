//! #856 회귀 시험: 샤드 발견 계약.
//! 빈 디렉터리 0건 성공, 비정규 샤드 이중 계수, 대문자 확장자·숨김 이름 침묵 소실,
//! 매니페스트와 어긋난 샤드 집합(종류 누락·추가·절단)이 오류로 드러나야 한다 (INV-02/03).
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-norm")
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_norm_856_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn run(shards: &Path, out: &Path) -> Output {
    Command::new(bin())
        .args(["check", "--shards"])
        .arg(shards)
        .arg("--out")
        .arg(out)
        .output()
        .unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 생산자(`klaw-sem`)와 같은 모양의 매니페스트를 쓴다. entries 는 (이름, 내용).
fn write_manifest(dir: &Path, entries: &[(&str, &[u8])]) {
    let mut sorted: Vec<(&str, &[u8])> = entries.to_vec();
    sorted.sort_by_key(|e| e.0);
    let mut root_input = b"klaw-shards-manifest-v1\n".to_vec();
    let (mut total_rows, mut total_bytes) = (0u64, 0u64);
    let mut lines = String::new();
    for (name, bytes) in &sorted {
        let sha = sha256_hex(bytes);
        let rows = bytes.iter().filter(|&&c| c == b'\n').count() as u64;
        total_rows += rows;
        total_bytes += bytes.len() as u64;
        root_input
            .extend_from_slice(format!("{name}\t{sha}\t{rows}\t{}\n", bytes.len()).as_bytes());
        lines.push_str(&format!(
            "{{\"shard_file\":\"{name}\",\"sha256\":\"{sha}\",\"rows\":{rows},\"byte_len\":{}}}\n",
            bytes.len()
        ));
    }
    lines.push_str(&format!(
        "{{\"_merkle_root\":\"{}\",\"count\":{},\"total_rows\":{total_rows},\"total_bytes\":{total_bytes}}}\n",
        sha256_hex(&root_input),
        sorted.len()
    ));
    fs::write(dir.join("_manifest.jsonl"), lines).unwrap();
}

#[test]
fn empty_dir_without_manifest_fails_but_zero_count_manifest_passes() {
    let root = tmpdir("empty");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    let r = run(&shards, &root.join("out1"));
    assert!(!r.status.success(), "빈 디렉터리가 0건 성공으로 통과했다");
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("매니페스트"),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    // 양성 대조: 생산자가 남긴 count=0 매니페스트가 있으면 정상 0건이다.
    write_manifest(&shards, &[]);
    let r = run(&shards, &root.join("out2"));
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nonregular_shard_names_are_rejected_not_double_counted_or_dropped() {
    for bad in [
        "norm-1.jsonl",
        "norm-001.jsonl",
        "norm-64.jsonl",
        "norm-backup.jsonl",
        "norm-.jsonl",
        "norm-03.JSONL",
        ".norm-00.jsonl",
        "..norm-00.jsonl",
        "...qty-00.jsonl",
        "NORM-00.jsonl",
        "qty-custom.jsonl",
    ] {
        let root = tmpdir("badname");
        let shards = root.join("shards");
        fs::create_dir_all(&shards).unwrap();
        // 정규 샤드와 함께 있어도 비정규 이름은 읽지 않고 거부한다 (이중 계수 방지).
        fs::write(shards.join("norm-00.jsonl"), "").unwrap();
        fs::write(shards.join(bad), "").unwrap();
        let r = run(&shards, &root.join("out"));
        assert!(
            !r.status.success(),
            "{bad} 가 거부되지 않았다: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        let _ = fs::remove_dir_all(&root);
    }
    // 양성 대조: 정규 이름만 있으면 통과한다.
    let root = tmpdir("goodname");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    for pre in ["norm", "qty", "def", "dl"] {
        fs::write(shards.join(format!("{pre}-63.jsonl")), "").unwrap();
    }
    let r = run(&shards, &root.join("out"));
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn manifest_mismatch_missing_extra_and_truncated_shards_fail() {
    // 양성: 매니페스트와 정확히 맞는 집합은 통과한다.
    let root = tmpdir("manifest_ok");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    fs::write(shards.join("qty-00.jsonl"), "").unwrap();
    write_manifest(&shards, &[("norm-00.jsonl", b""), ("qty-00.jsonl", b"")]);
    let r = run(&shards, &root.join("out"));
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let _ = fs::remove_dir_all(&root);

    // 종류 누락: 매니페스트에는 있는데 파일이 없다.
    let root = tmpdir("manifest_missing");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    write_manifest(&shards, &[("norm-00.jsonl", b""), ("qty-00.jsonl", b"")]);
    let r = run(&shards, &root.join("out"));
    assert!(
        !r.status.success(),
        "매니페스트에 있는 샤드 누락이 통과했다"
    );
    let _ = fs::remove_dir_all(&root);

    // 추가 파일: 매니페스트에 없는 샤드가 섞였다.
    let root = tmpdir("manifest_extra");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    fs::write(shards.join("norm-01.jsonl"), "").unwrap();
    write_manifest(&shards, &[("norm-00.jsonl", b"")]);
    let r = run(&shards, &root.join("out"));
    assert!(
        !r.status.success(),
        "매니페스트에 없는 추가 샤드가 통과했다"
    );
    let _ = fs::remove_dir_all(&root);

    // 절단·교체: 이름 집합은 같지만 내용이 매니페스트 해시와 다르다.
    // 디스크 내용은 그 자체로 유효한 0행 샤드이고 매니페스트만 1행을 주장하므로,
    // 해시·행수·크기 대조를 끄면(뮤턴트 M4) 레코드 파서 오류 없이 통과해 버린다.
    // 실패 사유가 매니페스트 불일치 진단인지까지 단언해 그 뮤턴트를 죽인다.
    let root = tmpdir("manifest_truncated");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    write_manifest(&shards, &[("norm-00.jsonl", b"{\"x\":1}\n")]);
    let r = run(&shards, &root.join("out"));
    assert!(
        !r.status.success(),
        "매니페스트 해시와 다른 샤드 내용이 통과했다"
    );
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("샤드 내용이 매니페스트와 어긋난다"),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn manifest_and_shard_symlinks_fail_closed() {
    use std::os::unix::fs::symlink;
    // 끊어진 _manifest.jsonl 심볼릭 링크: stat의 NotFound로 "매니페스트 없음"이
    // 되어 침묵 통과하면 안 된다 (INV-03/05).
    let root = tmpdir("manifest_dangling_link");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    symlink("missing-target", shards.join("_manifest.jsonl")).unwrap();
    let r = run(&shards, &root.join("out"));
    assert!(!r.status.success(), "끊어진 매니페스트 링크가 통과했다");
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("매니페스트가 일반 파일이 아니다"),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    let _ = fs::remove_dir_all(&root);

    // 외부의 유효한 매니페스트를 가리키는 링크도 생산자 계약(일반 파일) 밖이다.
    let root = tmpdir("manifest_external_link");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    let external = root.join("external_manifest.jsonl");
    write_manifest(&root, &[("norm-00.jsonl", b"")]);
    fs::rename(root.join("_manifest.jsonl"), &external).unwrap();
    symlink(&external, shards.join("_manifest.jsonl")).unwrap();
    let r = run(&shards, &root.join("out"));
    assert!(!r.status.success(), "링크 매니페스트가 통과했다");
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("매니페스트가 일반 파일이 아니다"),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    let _ = fs::remove_dir_all(&root);

    // 정규 이름 샤드 자체가 심볼릭 링크여도 따라가지 않고 거부한다.
    let root = tmpdir("shard_link");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    let external = root.join("external_shard.jsonl");
    fs::write(&external, "").unwrap();
    symlink(&external, shards.join("norm-00.jsonl")).unwrap();
    let r = run(&shards, &root.join("out"));
    assert!(!r.status.success(), "링크 샤드가 통과했다");
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("샤드가 일반 파일이 아니다"),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    let _ = fs::remove_dir_all(&root);

    // 양성 대조: 일반 파일 샤드+매니페스트는 통과한다.
    let root = tmpdir("manifest_regular");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    write_manifest(&shards, &[("norm-00.jsonl", b"")]);
    let r = run(&shards, &root.join("out"));
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn noncontract_jsonl_is_rejected_even_with_manifest() {
    // 종류 접두사가 맞지 않는 JSONL 은 생산자가 매니페스트에 싣지 않고 거부하는데,
    // 소비자가 침묵으로 버리면 미지 종류·구분자 변형 샤드가 소실된 채 성공한다.
    for bad in [
        "foo-00.jsonl",
        "keep.jsonl",
        "norm_00.jsonl",
        ".hidden.jsonl",
        "manifest.jsonl",
        "_manifest.JSONL",
        "._manifest.jsonl",
        "norm-00.jsonl.bak",
        "norm-01.jsonl ",
    ] {
        let root = tmpdir("noncontract");
        let shards = root.join("shards");
        fs::create_dir_all(&shards).unwrap();
        fs::write(shards.join("norm-00.jsonl"), "").unwrap();
        fs::write(shards.join(bad), "{\"x\":1}\n").unwrap();
        // 매니페스트가 정규 집합과 정확히 맞아도 계약 밖 JSONL 은 거부돼야 한다.
        write_manifest(&shards, &[("norm-00.jsonl", b"")]);
        let r = run(&shards, &root.join("out"));
        assert!(
            !r.status.success(),
            "{bad} 가 거부되지 않았다: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        let _ = fs::remove_dir_all(&root);
    }
    // count=0 매니페스트 + 구분자 변형 샤드만 있는 입력도 0건 성공이 아니다.
    let root = tmpdir("noncontract_zero");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm_00.jsonl"), "{\"x\":1}\n").unwrap();
    write_manifest(&shards, &[]);
    let r = run(&shards, &root.join("out"));
    assert!(
        !r.status.success(),
        "norm_00.jsonl 만 있는 입력이 0건 성공으로 통과했다"
    );
    let _ = fs::remove_dir_all(&root);

    // 양성 대조: `_` 메타 JSONL 과 비JSONL 파일은 생산자 계약대로 허용한다.
    let root = tmpdir("noncontract_ok");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    fs::write(shards.join("_meta.jsonl"), "{\"x\":1}\n").unwrap();
    fs::write(shards.join("keep.txt"), "KEEP\n").unwrap();
    write_manifest(&shards, &[("norm-00.jsonl", b"")]);
    let r = run(&shards, &root.join("out"));
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let _ = fs::remove_dir_all(&root);
}
