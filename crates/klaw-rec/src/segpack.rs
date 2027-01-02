//! 단일 `_sem_rec_manifest.bin` + 사전 직렬화 Zstd 세그먼트 Pack(`_rec_blobs.pack`) 아키텍처 (#36).
//!
//! 설계 불변식 (`INV-01`/`INV-02`/`INV-03`/`INV-06`/`INV-07`):
//! - 과소 무효화 0: `sem_version`, `rec_ver`, `json_style`, `np_enabled`, `extra_ord_deleg_sig`,
//!   법령별 `(law_sha256, ctx_sig, law_input_sig, LawKnpSig)` 및 `sem/<id>.jsonl` 4축 `SemFileStamp`
//!   (길이, `mtime`, `ctime`, Unix `(dev, ino)`)가 모두 일치해야 히트로 인정한다.
//! - 부분 기록 불신 & 원자적 스테이징: `_rec_blobs.pack` 과 `_sem_rec_manifest.bin` 은 16바이트
//!   `generation_nonce` 와 파일 길이로 1:1 결합되며, 모든 Zstd 청크 프레임(`KLWFRM01`)과 매니페스트 본문은
//!   비압축 길이 + SHA-256 다이제스트를 검증해 손상·절단·짝 불일치 시 경고 후 안전하게 `Miss` 재계산한다.
//! - 스트리밍 CoW 병합: 변경 법령 비율 10% 미만(`0 < dirty * 10 < total`)일 때 연속 파티션 구간
//!   `[first_law_idx..=last_law_idx]` 가 1:1 보존된 클린 청크는 재압축 없이 원시 Zstd 프레임 바이트를
//!   그대로 스트리밍 복사하고, 더티 청크만 샤드 오프셋 인덱스로 슬라이스 병합·재압축하여 콜드 빌드 대비
//!   전 산출물 바이트 `0-Diff` 를 보장한다.

use crate::rec::{ExpRow, LawKnpSig, PrecomputedLawCtx};
use crate::util::R;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const SEM_REC_MANIFEST_FILE: &str = "_sem_rec_manifest.bin";
pub const REC_BLOBS_PACK_FILE: &str = "_rec_blobs.pack";

const MANIFEST_MAGIC: &[u8; 8] = b"KLWSRM01";
const PACK_MAGIC: &[u8; 8] = b"KLWRBP01";
const FRAME_MAGIC: &[u8; 8] = b"KLWFRM01";
/// 포맷 버전 2: 매니페스트 내 `rec_ver`/`law_sha256`/`ctx_sig` 직렬화에서 Python pickle 바이트를 제거하고
/// 태그·길이 접두 정규 바이너리 서명(`KSIG1`)으로 전환한다 (`#2`). 구 v1(pickle 기반) 파일은 버전 불일치로 안전하게 Miss 재계산한다.
/// 포맷 버전 3: 줄 스캔 캐시(`CachedLawLineScan`)에 법령 정체성 `record_id` 해시 문자열을 실어
/// 캐시 적중 시에도 `LawBrief` 정체성을 원본 법령과 같게 복원한다 (`#2`). 구 v2 파일은 버전 불일치로
/// 안전하게 Miss 재계산한다(과잉 무효화만 허용, 과소 무효화 없음).
const FORMAT_VERSION: u32 = 3;

const MANIFEST_HEADER_LEN: usize = 8 + 4 + 8 + 8 + 32; // 60B
const PACK_HEADER_LEN: usize = 8 + 4 + 16; // 28B
const FRAME_HEADER_LEN: usize = 8 + 4 + 4 + 32; // 48B

/// 매니페스트 비압축 상한 (256 MiB: 5만 법령 × 256 샤드 오프셋 인덱스 수용).
const MAX_MANIFEST_RAW_BYTES: u64 = 256 * 1024 * 1024;
const MAX_MANIFEST_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// 단일 청크 비압축 상한 (64 MiB: 단일 거대 법령 슬라이스 수용).
const MAX_CHUNK_RAW_BYTES: u32 = 64 * 1024 * 1024;
/// 단일 청크 압축 프레임 상한 (`KLWFRM01` 헤더 포함 65 MiB: 무상한 할당 차단, N2).
const MAX_CHUNK_FRAME_BYTES: u32 = MAX_CHUNK_RAW_BYTES + 1024 * 1024;

pub const DEFAULT_TARGET_CHUNK_BYTES: usize = 256 * 1024;
pub const DEFAULT_ZSTD_LEVEL: i32 = 1;

pub const SHARD_KINDS: [&str; 4] = ["norm", "qty", "def", "dl"];
pub const NUM_SHARDS_PER_KIND: usize = 64;
pub const NUM_SHARD_BUCKETS: usize = 4 * NUM_SHARDS_PER_KIND; // 256

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn shard_bucket_index(kind: &str, shard_no: u32) -> Option<usize> {
    if shard_no as usize >= NUM_SHARDS_PER_KIND {
        return None;
    }
    let ki = match kind {
        "norm" => 0,
        "qty" => 1,
        "def" => 2,
        "dl" => 3,
        _ => return None,
    };
    Some(ki * NUM_SHARDS_PER_KIND + shard_no as usize)
}

pub fn shard_bucket_file_name(bucket_idx: usize) -> String {
    let ki = bucket_idx / NUM_SHARDS_PER_KIND;
    let no = bucket_idx % NUM_SHARDS_PER_KIND;
    format!("{}-{no:02}.jsonl", SHARD_KINDS[ki])
}

pub fn next_generation_nonce() -> [u8; 16] {
    let mut h = Sha256::new();
    h.update(b"klaw-segpack-nonce-v1\0");
    h.update(std::process::id().to_le_bytes());
    h.update(NONCE_SEQ.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    h.update(now_ns.to_le_bytes());
    let d = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&d[..16]);
    out
}

/// `sem/<id>.jsonl` 을 `open` 하지 않고 `symlink_metadata` 만으로 변조·교체·삭제·심링크화를 감지하는 4축 스탬프 (#36).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SemFileStamp {
    pub byte_len: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: u32,
    pub ctime_sec: i64,
    pub ctime_nsec: u32,
    pub dev: u64,
    pub ino: u64,
}

impl SemFileStamp {
    pub fn from_path(path: &Path) -> Option<Self> {
        let md = fs::symlink_metadata(path).ok()?;
        if !md.file_type().is_file() {
            return None;
        }
        Self::from_metadata(&md)
    }

    pub fn from_metadata(md: &fs::Metadata) -> Option<Self> {
        if !md.file_type().is_file() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                byte_len: md.len(),
                mtime_sec: md.mtime(),
                mtime_nsec: md.mtime_nsec().clamp(0, 999_999_999) as u32,
                ctime_sec: md.ctime(),
                ctime_nsec: md.ctime_nsec().clamp(0, 999_999_999) as u32,
                dev: md.dev(),
                ino: md.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            let (mtime_sec, mtime_nsec) = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs() as i64, d.subsec_nanos()))
                .unwrap_or((0, 0));
            let (ctime_sec, ctime_nsec) = md
                .created()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs() as i64, d.subsec_nanos()))
                .unwrap_or((0, 0));
            Some(Self {
                byte_len: md.len(),
                mtime_sec,
                mtime_nsec,
                ctime_sec,
                ctime_nsec,
                dev: 0,
                ino: 0,
            })
        }
    }
}

pub type CachedOrdRow = (String, i64, i64, Vec<u8>);

/// `laws.jsonl` 단일 패스 스캔 가속용 줄 단위 메타 캐시 엔트리 (`line_sha256` 키, 문맥 전용 법령 포함).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedLawLineScan {
    pub line_sha256: [u8; 32],
    /// 원본 법령의 `klaw.law_identity.v1` `RecordId` 해시 문자열(64자 hex, `#2`).
    /// 줄 캐시 적중 시 `LawBrief.record_id`를 재파싱 없이 복원하기 위해 함께 저장한다.
    pub record_id: String,
    pub law_id: String,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub context: bool,
    pub volatile: bool,
    pub law_sha256_sig: Vec<u8>,
    pub law_input_sig: String,
    pub ord_result: Result<Vec<CachedOrdRow>, String>,
    pub pre_ctx: Result<PrecomputedLawCtx, String>,
}

/// `_sem_rec_manifest.bin` 에 수록되는 비문맥 활성 법령 엔트리 (`law_order_idx = 0..N`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestLawEntry {
    pub law_id: String,
    pub law_sha256_sig: Vec<u8>,
    pub ctx_sig_bytes: Vec<u8>,
    pub law_input_sig: String,
    pub knp_sig: LawKnpSig,
    pub sem_sha256_hex: String,
    pub sem_rows: u64,
    pub sem_byte_len: u64,
    pub sem_stamp: SemFileStamp,
    /// 256개 샤드 버킷 중 이 법령이 1바이트 이상 기록한 버킷 비트맵 (`N1` 스팬 완전성 검증용).
    pub shard_presence_bitmap: [u64; 4],
    pub has_typing_slice: bool,
    pub has_penalty_slice: bool,
}

impl ManifestLawEntry {
    pub fn set_shard_present(&mut self, bucket_idx: usize) {
        if bucket_idx < NUM_SHARD_BUCKETS {
            self.shard_presence_bitmap[bucket_idx / 64] |= 1u64 << (bucket_idx % 64);
        }
    }

    pub fn has_shard_slice(&self, bucket_idx: usize) -> bool {
        bucket_idx < NUM_SHARD_BUCKETS
            && (self.shard_presence_bitmap[bucket_idx / 64] & (1u64 << (bucket_idx % 64))) != 0
    }
}

/// 청크 내부에서 단일 법령(`law_order_idx`)이 차지하는 비압축 바이트 슬라이스 오프셋 인덱스.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LawSliceSpan {
    pub law_order_idx: u32,
    pub rel_offset: u32,
    pub byte_len: u32,
    pub rows: u32,
}

/// `_rec_blobs.pack` 내의 독립 Zstd 청크 프레임 메타데이터.
/// `[first_law_idx..=last_law_idx]` 는 이 채널에 0바이트를 낸 법령까지 포함한 연속 파티션 구간이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkFrameMeta {
    pub pack_offset: u64,
    pub frame_len: u32,
    pub raw_len: u32,
    pub raw_rows: u32,
    pub raw_sha256: [u8; 32],
    pub first_law_idx: u32,
    pub last_law_idx: u32,
    pub spans: Vec<LawSliceSpan>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelMeta {
    pub total_bytes: u64,
    pub total_rows: u64,
    pub channel_sha256: [u8; 32],
    pub chunks: Vec<ChunkFrameMeta>,
}

impl ChannelMeta {
    pub fn empty() -> Self {
        Self {
            total_bytes: 0,
            total_rows: 0,
            channel_sha256: Sha256::digest(b"").into(),
            chunks: Vec::new(),
        }
    }
}

/// 법령 1건의 통계·벌칙 카운터 직렬화 페이로드 (`stats_channel` 슬라이스 내용).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LawStatsBlob {
    pub st_json_bytes: Vec<u8>,
    pub expired_counts: [i64; 5],
    /// `(key_json_bytes, count)` 순서 보존 쌍 (`penalty_stats` Counter 합산용).
    pub penalty_counter_pairs: Vec<(Vec<u8>, i64)>,
}

impl LawStatsBlob {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = BinWriter::with_capacity(self.st_json_bytes.len() + 128);
        w.write_bytes(&self.st_json_bytes);
        for &c in &self.expired_counts {
            w.write_i64(c);
        }
        w.write_u32(self.penalty_counter_pairs.len() as u32);
        for (k, v) in &self.penalty_counter_pairs {
            w.write_bytes(k);
            w.write_i64(*v);
        }
        w.into_inner()
    }

    pub fn decode(bytes: &[u8]) -> R<Self> {
        let mut r = BinReader::new(bytes);
        let st_json_bytes = r.read_bytes()?;
        let mut expired_counts = [0i64; 5];
        for slot in &mut expired_counts {
            *slot = r.read_i64()?;
        }
        let n_pairs = r.read_u32()? as usize;
        if n_pairs > 1_000_000 {
            return Err(format!("segpack stats pair count exceeds cap: {n_pairs}"));
        }
        let mut penalty_counter_pairs = Vec::with_capacity(n_pairs.min(1024));
        for _ in 0..n_pairs {
            let k = r.read_bytes()?;
            let v = r.read_i64()?;
            penalty_counter_pairs.push((k, v));
        }
        r.ensure_eof()?;
        Ok(Self {
            st_json_bytes,
            expired_counts,
            penalty_counter_pairs,
        })
    }
}

/// 100% 캐시 적중(동일 법령 순서 + 무오류) 시 준용 전파까지 `sem/*.jsonl` 재열람 0회로 복원하기 위한 스냅샷.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedJunyongSnapshot {
    pub edges_sig: [u8; 32],
    pub moved: u64,
    /// `(norm_shard_no 0..63, appended_bytes)`
    pub norm_appends: Vec<(u32, Vec<u8>)>,
    pub audit_bytes: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemRecManifest {
    pub pack_generation_nonce: [u8; 16],
    pub pack_file_len: u64,
    pub code_build_sig: String,
    pub sem_version: String,
    pub rec_ver_sig: Vec<u8>,
    pub json_style: u8,
    pub np_enabled: bool,
    pub knp_env_sig: String,
    pub extra_ord_deleg_sig: String,
    pub line_scan_cache: Vec<CachedLawLineScan>,
    pub laws: Vec<ManifestLawEntry>,
    pub shard_channels: Vec<ChannelMeta>, // len == 256
    pub typing_channel: ChannelMeta,
    pub penalty_channel: ChannelMeta,
    pub stats_channel: ChannelMeta,
    /// 직전 실행이 무오류 완주했을 때의 사전 직렬화된 `coverage.json` (junyong_edges 부착 전 기본 객체 JSON) 및 `penalty_stats.json`.
    pub cached_coverage_base_json: Option<Vec<u8>>,
    pub cached_penalty_stats_json: Option<Vec<u8>>,
    pub cached_junyong: Option<CachedJunyongSnapshot>,
}

#[derive(Clone, Copy, Debug)]
pub struct PackBuildOptions {
    pub target_chunk_bytes: usize,
    pub zstd_level: i32,
}

impl Default for PackBuildOptions {
    fn default() -> Self {
        let target_chunk_bytes = std::env::var("KLAW_REC_PACK_CHUNK_BYTES")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&n| (64..=64 * 1024 * 1024).contains(&n))
            .unwrap_or(DEFAULT_TARGET_CHUNK_BYTES);
        Self {
            target_chunk_bytes,
            zstd_level: DEFAULT_ZSTD_LEVEL,
        }
    }
}

/// 손상·절단·짝 불일치가 감지된 기존 `_sem_rec_manifest.bin` 과 `_rec_blobs.pack` 을 제거한다.
pub fn purge_corrupt_pack_pair(sem_dir: &Path) {
    let _ = fs::remove_file(sem_dir.join(SEM_REC_MANIFEST_FILE));
    let _ = fs::remove_file(sem_dir.join(REC_BLOBS_PACK_FILE));
}

/// 신규 또는 재계산된 법령 1건이 세그먼트 Pack 에 기록할 모든 직렬화 슬라이스 묶음.
#[derive(Clone, Debug)]
pub struct FreshLawPackData {
    pub entry: ManifestLawEntry,
    /// 비어 있지 않은 샤드 버킷 슬라이스 `(bucket_idx 0..256, bytes, rows)`
    pub shard_slices: Vec<(usize, Vec<u8>, u32)>,
    pub typing_bytes: Vec<u8>,
    pub typing_rows: u32,
    pub penalty_bytes: Vec<u8>,
    pub penalty_rows: u32,
    pub stats_blob: LawStatsBlob,
}

/// 병합 계획에서 현재 법령 `new_order_idx` 의 데이터 원천.
#[derive(Clone, Debug)]
pub enum LawMergeSource {
    Hit {
        old_order_idx: u32,
        updated_entry: ManifestLawEntry,
    },
    Fresh(Box<FreshLawPackData>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PackMergeStats {
    pub used_cow: bool,
    pub cow_reused_chunks: u64,
    pub rebuilt_chunks: u64,
}

// ---------------------------------------------------------------- Binary Codec

struct BinWriter {
    buf: Vec<u8>,
}

impl BinWriter {
    fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }
    fn into_inner(self) -> Vec<u8> {
        self.buf
    }
    fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn write_bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }
    fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn write_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn write_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn write_fixed<const N: usize>(&mut self, v: &[u8; N]) {
        self.buf.extend_from_slice(v);
    }
    fn write_bytes(&mut self, v: &[u8]) {
        self.write_u64(v.len() as u64);
        self.buf.extend_from_slice(v);
    }
    fn write_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
    }
    fn write_opt_str(&mut self, s: &Option<String>) {
        match s {
            None => self.write_u8(0),
            Some(x) => {
                self.write_u8(1);
                self.write_str(x);
            }
        }
    }
    fn write_opt_bytes(&mut self, b: &Option<Vec<u8>>) {
        match b {
            None => self.write_u8(0),
            Some(x) => {
                self.write_u8(1);
                self.write_bytes(x);
            }
        }
    }
}

struct BinReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> R<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| "segpack decode overflow".to_string())?;
        if end > self.buf.len() {
            return Err(format!(
                "segpack unexpected EOF at {}+{} > {}",
                self.pos,
                n,
                self.buf.len()
            ));
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn ensure_eof(&self) -> R<()> {
        if self.pos != self.buf.len() {
            return Err(format!(
                "segpack trailing bytes: {} remaining",
                self.buf.len() - self.pos
            ));
        }
        Ok(())
    }
    fn read_u8(&mut self) -> R<u8> {
        Ok(self.take(1)?[0])
    }
    fn read_bool(&mut self) -> R<bool> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(format!("segpack invalid bool byte: {b}")),
        }
    }
    fn read_u32(&mut self) -> R<u32> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn read_u64(&mut self) -> R<u64> {
        let s = self.take(8)?;
        Ok(u64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }
    fn read_i64(&mut self) -> R<i64> {
        let s = self.take(8)?;
        Ok(i64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }
    fn read_fixed<const N: usize>(&mut self) -> R<[u8; N]> {
        let s = self.take(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(s);
        Ok(out)
    }
    fn read_bytes(&mut self) -> R<Vec<u8>> {
        let len = self.read_u64()?;
        if len > MAX_MANIFEST_RAW_BYTES {
            return Err(format!("segpack byte field exceeds cap: {len}"));
        }
        Ok(self.take(len as usize)?.to_vec())
    }
    fn read_str(&mut self) -> R<String> {
        let b = self.read_bytes()?;
        String::from_utf8(b).map_err(|e| format!("segpack invalid utf-8: {e}"))
    }
    fn read_opt_str(&mut self) -> R<Option<String>> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.read_str()?)),
            t => Err(format!("segpack invalid option tag: {t}")),
        }
    }
    fn read_opt_bytes(&mut self) -> R<Option<Vec<u8>>> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.read_bytes()?)),
            t => Err(format!("segpack invalid option tag: {t}")),
        }
    }
}

fn write_stamp(w: &mut BinWriter, s: &SemFileStamp) {
    w.write_u64(s.byte_len);
    w.write_i64(s.mtime_sec);
    w.write_u32(s.mtime_nsec);
    w.write_i64(s.ctime_sec);
    w.write_u32(s.ctime_nsec);
    w.write_u64(s.dev);
    w.write_u64(s.ino);
}

fn read_stamp(r: &mut BinReader<'_>) -> R<SemFileStamp> {
    Ok(SemFileStamp {
        byte_len: r.read_u64()?,
        mtime_sec: r.read_i64()?,
        mtime_nsec: r.read_u32()?,
        ctime_sec: r.read_i64()?,
        ctime_nsec: r.read_u32()?,
        dev: r.read_u64()?,
        ino: r.read_u64()?,
    })
}

fn write_exp_rows(w: &mut BinWriter, rows: &[ExpRow]) {
    w.write_u32(rows.len() as u32);
    for &(a, p, it, d, b) in rows {
        w.write_i64(a);
        w.write_i64(p);
        w.write_i64(it);
        w.write_i64(d[0]);
        w.write_i64(d[1]);
        w.write_i64(d[2]);
        w.write_bool(b);
    }
}

fn read_exp_rows(r: &mut BinReader<'_>) -> R<Vec<ExpRow>> {
    let n = r.read_u32()? as usize;
    if n > 1_000_000 {
        return Err(format!("segpack exp_rows count exceeds cap: {n}"));
    }
    let mut out = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        let a = r.read_i64()?;
        let p = r.read_i64()?;
        let it = r.read_i64()?;
        let d0 = r.read_i64()?;
        let d1 = r.read_i64()?;
        let d2 = r.read_i64()?;
        let b = r.read_bool()?;
        out.push((a, p, it, [d0, d1, d2], b));
    }
    Ok(out)
}

fn write_pre_ctx(w: &mut BinWriter, res: &Result<PrecomputedLawCtx, String>) {
    match res {
        Err(e) => {
            w.write_u8(0);
            w.write_str(e);
        }
        Ok(PrecomputedLawCtx::NonStatute {
            fam,
            level,
            doc,
            case_atom,
            fams,
        }) => {
            w.write_u8(1);
            w.write_str(fam);
            w.write_i64(*level);
            w.write_str(doc);
            w.write_opt_str(case_atom);
            match fams {
                None => w.write_u8(0),
                Some(list) => {
                    w.write_u8(1);
                    w.write_u32(list.len() as u32);
                    for f in list {
                        w.write_str(f);
                    }
                }
            }
        }
        Ok(PrecomputedLawCtx::Statute {
            id,
            base_fam,
            explicit_fam,
            needs_nonstandard_infer,
            arts_inferred_fam,
            org_suffix,
            level,
            skip_sorted,
            expired,
            doc,
        }) => {
            w.write_u8(2);
            w.write_str(id);
            w.write_str(base_fam);
            w.write_opt_str(explicit_fam);
            w.write_bool(*needs_nonstandard_infer);
            w.write_opt_str(arts_inferred_fam);
            w.write_opt_str(org_suffix);
            w.write_i64(*level);
            w.write_u32(skip_sorted.len() as u32);
            for &c in skip_sorted {
                w.write_i64(c);
            }
            write_exp_rows(w, expired);
            w.write_str(doc);
        }
    }
}

fn read_pre_ctx(r: &mut BinReader<'_>) -> R<Result<PrecomputedLawCtx, String>> {
    match r.read_u8()? {
        0 => Ok(Err(r.read_str()?)),
        1 => {
            let fam = r.read_str()?;
            let level = r.read_i64()?;
            let doc = r.read_str()?;
            let case_atom = r.read_opt_str()?;
            let fams = match r.read_u8()? {
                0 => None,
                1 => {
                    let n = r.read_u32()? as usize;
                    if n > 100_000 {
                        return Err(format!("segpack fams count exceeds cap: {n}"));
                    }
                    let mut v = Vec::with_capacity(n.min(64));
                    for _ in 0..n {
                        v.push(r.read_str()?);
                    }
                    Some(v)
                }
                t => return Err(format!("segpack invalid fams tag: {t}")),
            };
            Ok(Ok(PrecomputedLawCtx::NonStatute {
                fam,
                level,
                doc,
                case_atom,
                fams,
            }))
        }
        2 => {
            let id = r.read_str()?;
            let base_fam = r.read_str()?;
            let explicit_fam = r.read_opt_str()?;
            let needs_nonstandard_infer = r.read_bool()?;
            let arts_inferred_fam = r.read_opt_str()?;
            let org_suffix = r.read_opt_str()?;
            let level = r.read_i64()?;
            let n_skip = r.read_u32()? as usize;
            if n_skip > 1_000_000 {
                return Err(format!("segpack skip_sorted exceeds cap: {n_skip}"));
            }
            let mut skip_sorted = Vec::with_capacity(n_skip.min(256));
            for _ in 0..n_skip {
                skip_sorted.push(r.read_i64()?);
            }
            let expired = read_exp_rows(r)?;
            let doc = r.read_str()?;
            Ok(Ok(PrecomputedLawCtx::Statute {
                id,
                base_fam,
                explicit_fam,
                needs_nonstandard_infer,
                arts_inferred_fam,
                org_suffix,
                level,
                skip_sorted,
                expired,
                doc,
            }))
        }
        t => Err(format!("segpack invalid pre_ctx tag: {t}")),
    }
}

fn write_channel(w: &mut BinWriter, ch: &ChannelMeta) {
    w.write_u64(ch.total_bytes);
    w.write_u64(ch.total_rows);
    w.write_fixed(&ch.channel_sha256);
    w.write_u32(ch.chunks.len() as u32);
    for c in &ch.chunks {
        w.write_u64(c.pack_offset);
        w.write_u32(c.frame_len);
        w.write_u32(c.raw_len);
        w.write_u32(c.raw_rows);
        w.write_fixed(&c.raw_sha256);
        w.write_u32(c.first_law_idx);
        w.write_u32(c.last_law_idx);
        w.write_u32(c.spans.len() as u32);
        for s in &c.spans {
            w.write_u32(s.law_order_idx);
            w.write_u32(s.rel_offset);
            w.write_u32(s.byte_len);
            w.write_u32(s.rows);
        }
    }
}

fn read_channel(r: &mut BinReader<'_>) -> R<ChannelMeta> {
    let total_bytes = r.read_u64()?;
    let total_rows = r.read_u64()?;
    let channel_sha256 = r.read_fixed::<32>()?;
    let n_chunks = r.read_u32()? as usize;
    if n_chunks > 1_000_000 {
        return Err(format!("segpack chunk count exceeds cap: {n_chunks}"));
    }
    let mut chunks = Vec::with_capacity(n_chunks.min(256));
    for _ in 0..n_chunks {
        let pack_offset = r.read_u64()?;
        let frame_len = r.read_u32()?;
        let raw_len = r.read_u32()?;
        let raw_rows = r.read_u32()?;
        let raw_sha256 = r.read_fixed::<32>()?;
        let first_law_idx = r.read_u32()?;
        let last_law_idx = r.read_u32()?;
        if first_law_idx > last_law_idx {
            return Err(format!(
                "segpack invalid chunk partition range: {first_law_idx}..={last_law_idx}"
            ));
        }
        let n_spans = r.read_u32()? as usize;
        if n_spans > 1_000_000 {
            return Err(format!("segpack span count exceeds cap: {n_spans}"));
        }
        let mut spans = Vec::with_capacity(n_spans.min(512));
        for _ in 0..n_spans {
            let law_order_idx = r.read_u32()?;
            let rel_offset = r.read_u32()?;
            let byte_len = r.read_u32()?;
            let rows = r.read_u32()?;
            if rel_offset
                .checked_add(byte_len)
                .map_or(true, |end| end > raw_len)
            {
                return Err(format!(
                    "segpack span out of chunk bounds: {rel_offset}+{byte_len} > {raw_len}"
                ));
            }
            if law_order_idx < first_law_idx || law_order_idx > last_law_idx {
                return Err(format!(
                    "segpack span law_order_idx {law_order_idx} outside chunk range {first_law_idx}..={last_law_idx}"
                ));
            }
            spans.push(LawSliceSpan {
                law_order_idx,
                rel_offset,
                byte_len,
                rows,
            });
        }
        chunks.push(ChunkFrameMeta {
            pack_offset,
            frame_len,
            raw_len,
            raw_rows,
            raw_sha256,
            first_law_idx,
            last_law_idx,
            spans,
        });
    }
    Ok(ChannelMeta {
        total_bytes,
        total_rows,
        channel_sha256,
        chunks,
    })
}

impl SemRecManifest {
    pub fn encode_compressed(&self, zstd_level: i32) -> R<Vec<u8>> {
        if self.shard_channels.len() != NUM_SHARD_BUCKETS {
            return Err(format!(
                "segpack shard_channels len must be {NUM_SHARD_BUCKETS}, got {}",
                self.shard_channels.len()
            ));
        }
        let mut w = BinWriter::with_capacity(64 * 1024);
        w.write_fixed(&self.pack_generation_nonce);
        w.write_u64(self.pack_file_len);
        w.write_str(&self.code_build_sig);
        w.write_str(&self.sem_version);
        w.write_bytes(&self.rec_ver_sig);
        w.write_u8(self.json_style);
        w.write_bool(self.np_enabled);
        w.write_str(&self.knp_env_sig);
        w.write_str(&self.extra_ord_deleg_sig);

        w.write_u32(self.line_scan_cache.len() as u32);
        for ls in &self.line_scan_cache {
            w.write_fixed(&ls.line_sha256);
            w.write_str(&ls.record_id);
            w.write_str(&ls.law_id);
            w.write_opt_str(&ls.name);
            w.write_opt_str(&ls.kind);
            w.write_bool(ls.context);
            w.write_bool(ls.volatile);
            w.write_bytes(&ls.law_sha256_sig);
            w.write_str(&ls.law_input_sig);
            match &ls.ord_result {
                Err(e) => {
                    w.write_u8(0);
                    w.write_str(e);
                }
                Ok(rows) => {
                    w.write_u8(1);
                    w.write_u32(rows.len() as u32);
                    for (lid, code, pno, jb) in rows {
                        w.write_str(lid);
                        w.write_i64(*code);
                        w.write_i64(*pno);
                        w.write_bytes(jb);
                    }
                }
            }
            write_pre_ctx(&mut w, &ls.pre_ctx);
        }

        w.write_u32(self.laws.len() as u32);
        for l in &self.laws {
            w.write_str(&l.law_id);
            w.write_bytes(&l.law_sha256_sig);
            w.write_bytes(&l.ctx_sig_bytes);
            w.write_str(&l.law_input_sig);
            w.write_u32(l.knp_sig.np_queries.len() as u32);
            for q in &l.knp_sig.np_queries {
                w.write_str(q);
            }
            w.write_fixed(&l.knp_sig.knp_res_hash);
            w.write_str(&l.sem_sha256_hex);
            w.write_u64(l.sem_rows);
            w.write_u64(l.sem_byte_len);
            write_stamp(&mut w, &l.sem_stamp);
            for &word in &l.shard_presence_bitmap {
                w.write_u64(word);
            }
            w.write_bool(l.has_typing_slice);
            w.write_bool(l.has_penalty_slice);
        }

        for ch in &self.shard_channels {
            write_channel(&mut w, ch);
        }
        write_channel(&mut w, &self.typing_channel);
        write_channel(&mut w, &self.penalty_channel);
        write_channel(&mut w, &self.stats_channel);

        w.write_opt_bytes(&self.cached_coverage_base_json);
        w.write_opt_bytes(&self.cached_penalty_stats_json);
        match &self.cached_junyong {
            None => w.write_u8(0),
            Some(jy) => {
                w.write_u8(1);
                w.write_fixed(&jy.edges_sig);
                w.write_u64(jy.moved);
                w.write_u32(jy.norm_appends.len() as u32);
                for (sno, bytes) in &jy.norm_appends {
                    w.write_u32(*sno);
                    w.write_bytes(bytes);
                }
                w.write_opt_bytes(&jy.audit_bytes);
            }
        }

        let raw = w.into_inner();
        let raw_sha256: [u8; 32] = Sha256::digest(&raw).into();
        let compressed = zstd::bulk::compress(&raw, zstd_level)
            .map_err(|e| format!("segpack manifest zstd compress: {e}"))?;
        let mut out = Vec::with_capacity(MANIFEST_HEADER_LEN + compressed.len());
        out.extend_from_slice(MANIFEST_MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&(raw.len() as u64).to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u64).to_le_bytes());
        out.extend_from_slice(&raw_sha256);
        out.extend_from_slice(&compressed);
        Ok(out)
    }

    pub fn decode_compressed(bytes: &[u8]) -> R<Self> {
        if bytes.len() < MANIFEST_HEADER_LEN {
            return Err(format!(
                "segpack manifest truncated header ({}B < {MANIFEST_HEADER_LEN}B)",
                bytes.len()
            ));
        }
        if &bytes[..8] != MANIFEST_MAGIC {
            return Err("segpack manifest magic mismatch".to_string());
        }
        let ver = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if ver != FORMAT_VERSION {
            return Err(format!(
                "segpack manifest version mismatch ({ver} != {FORMAT_VERSION})"
            ));
        }
        let raw_len = u64::from_le_bytes(bytes[12..20].try_into().unwrap());
        let comp_len = u64::from_le_bytes(bytes[20..28].try_into().unwrap());
        let mut expect_sha = [0u8; 32];
        expect_sha.copy_from_slice(&bytes[28..60]);
        if raw_len > MAX_MANIFEST_RAW_BYTES {
            return Err(format!("segpack manifest raw_len exceeds cap: {raw_len}"));
        }
        if MANIFEST_HEADER_LEN as u64 + comp_len != bytes.len() as u64 {
            return Err(format!(
                "segpack manifest frame length mismatch: header+{comp_len} != {}",
                bytes.len()
            ));
        }
        let raw = zstd::bulk::decompress(&bytes[MANIFEST_HEADER_LEN..], raw_len as usize)
            .map_err(|e| format!("segpack manifest zstd decompress: {e}"))?;
        if raw.len() as u64 != raw_len {
            return Err(format!(
                "segpack manifest decompressed size mismatch: {} != {raw_len}",
                raw.len()
            ));
        }
        let got_sha: [u8; 32] = Sha256::digest(&raw).into();
        if got_sha != expect_sha {
            return Err("segpack manifest body sha256 mismatch".to_string());
        }

        let mut r = BinReader::new(&raw);
        let pack_generation_nonce = r.read_fixed::<16>()?;
        let pack_file_len = r.read_u64()?;
        let code_build_sig = r.read_str()?;
        let sem_version = r.read_str()?;
        let rec_ver_sig = r.read_bytes()?;
        let json_style = r.read_u8()?;
        let np_enabled = r.read_bool()?;
        let knp_env_sig = r.read_str()?;
        let extra_ord_deleg_sig = r.read_str()?;

        let n_ls = r.read_u32()? as usize;
        if n_ls > 2_000_000 {
            return Err(format!("segpack line_scan_cache exceeds cap: {n_ls}"));
        }
        let mut line_scan_cache = Vec::with_capacity(n_ls.min(4096));
        for _ in 0..n_ls {
            let line_sha256 = r.read_fixed::<32>()?;
            let record_id = r.read_str()?;
            if record_id.len() != 64 || !record_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!(
                    "segpack line_scan record_id is not a 64-char hex hash: {record_id:?}"
                ));
            }
            let law_id = r.read_str()?;
            let name = r.read_opt_str()?;
            let kind = r.read_opt_str()?;
            let context = r.read_bool()?;
            let volatile = r.read_bool()?;
            let law_sha256_sig = r.read_bytes()?;
            let law_input_sig = r.read_str()?;
            let ord_result = match r.read_u8()? {
                0 => Err(r.read_str()?),
                1 => {
                    let nr = r.read_u32()? as usize;
                    if nr > 1_000_000 {
                        return Err(format!("segpack ord_result rows exceed cap: {nr}"));
                    }
                    let mut rows = Vec::with_capacity(nr.min(64));
                    for _ in 0..nr {
                        let lid = r.read_str()?;
                        let code = r.read_i64()?;
                        let pno = r.read_i64()?;
                        let jb = r.read_bytes()?;
                        rows.push((lid, code, pno, jb));
                    }
                    Ok(rows)
                }
                t => return Err(format!("segpack invalid ord_result tag: {t}")),
            };
            let pre_ctx = read_pre_ctx(&mut r)?;
            line_scan_cache.push(CachedLawLineScan {
                line_sha256,
                record_id,
                law_id,
                name,
                kind,
                context,
                volatile,
                law_sha256_sig,
                law_input_sig,
                ord_result,
                pre_ctx,
            });
        }

        let n_laws = r.read_u32()? as usize;
        if n_laws > 2_000_000 {
            return Err(format!("segpack laws count exceeds cap: {n_laws}"));
        }
        let mut laws = Vec::with_capacity(n_laws.min(4096));
        for _ in 0..n_laws {
            let law_id = r.read_str()?;
            let law_sha256_sig = r.read_bytes()?;
            let ctx_sig_bytes = r.read_bytes()?;
            let law_input_sig = r.read_str()?;
            let nq = r.read_u32()? as usize;
            if nq > 1_000_000 {
                return Err(format!("segpack np_queries exceeds cap: {nq}"));
            }
            let mut np_queries = Vec::with_capacity(nq.min(128));
            for _ in 0..nq {
                np_queries.push(r.read_str()?);
            }
            let knp_res_hash = r.read_fixed::<32>()?;
            let sem_sha256_hex = r.read_str()?;
            let sem_rows = r.read_u64()?;
            let sem_byte_len = r.read_u64()?;
            let sem_stamp = read_stamp(&mut r)?;
            let shard_presence_bitmap =
                [r.read_u64()?, r.read_u64()?, r.read_u64()?, r.read_u64()?];
            let has_typing_slice = r.read_bool()?;
            let has_penalty_slice = r.read_bool()?;
            laws.push(ManifestLawEntry {
                law_id,
                law_sha256_sig,
                ctx_sig_bytes,
                law_input_sig,
                knp_sig: LawKnpSig {
                    np_queries,
                    knp_res_hash,
                },
                sem_sha256_hex,
                sem_rows,
                sem_byte_len,
                sem_stamp,
                shard_presence_bitmap,
                has_typing_slice,
                has_penalty_slice,
            });
        }

        let mut shard_channels = Vec::with_capacity(NUM_SHARD_BUCKETS);
        for _ in 0..NUM_SHARD_BUCKETS {
            shard_channels.push(read_channel(&mut r)?);
        }
        let typing_channel = read_channel(&mut r)?;
        let penalty_channel = read_channel(&mut r)?;
        let stats_channel = read_channel(&mut r)?;

        let cached_coverage_base_json = r.read_opt_bytes()?;
        let cached_penalty_stats_json = r.read_opt_bytes()?;
        let cached_junyong = match r.read_u8()? {
            0 => None,
            1 => {
                let edges_sig = r.read_fixed::<32>()?;
                let moved = r.read_u64()?;
                let na = r.read_u32()? as usize;
                if na > NUM_SHARDS_PER_KIND {
                    return Err(format!("segpack junyong norm_appends exceeds 64: {na}"));
                }
                let mut norm_appends = Vec::with_capacity(na);
                for _ in 0..na {
                    let sno = r.read_u32()?;
                    if sno as usize >= NUM_SHARDS_PER_KIND {
                        return Err(format!("segpack invalid junyong shard_no: {sno}"));
                    }
                    let bytes = r.read_bytes()?;
                    norm_appends.push((sno, bytes));
                }
                let audit_bytes = r.read_opt_bytes()?;
                Some(CachedJunyongSnapshot {
                    edges_sig,
                    moved,
                    norm_appends,
                    audit_bytes,
                })
            }
            t => return Err(format!("segpack invalid junyong tag: {t}")),
        };
        r.ensure_eof()?;

        let manifest = Self {
            pack_generation_nonce,
            pack_file_len,
            code_build_sig,
            sem_version,
            rec_ver_sig,
            json_style,
            np_enabled,
            knp_env_sig,
            extra_ord_deleg_sig,
            line_scan_cache,
            laws,
            shard_channels,
            typing_channel,
            penalty_channel,
            stats_channel,
            cached_coverage_base_json,
            cached_penalty_stats_json,
            cached_junyong,
        };
        manifest.validate_channel_completeness()?;
        Ok(manifest)
    }

    /// 매니페스트에 수록된 모든 채널(`256` 샤드 + `typing` + `penalty` + `stats`)의 청크 프레임 범위가
    /// `pack_file_len` 및 `MAX_CHUNK_FRAME_BYTES` 이내인지(`N2`), 그리고 각 법령의 비어 있지 않은 슬라이스 스팬이
    /// 누락·중복 없이 1:1 대응하는지(`N1`) 검증한다 (`INV-07`).
    pub fn validate_channel_completeness(&self) -> R<()> {
        let n_laws = self.laws.len();
        let check_one = |label: &str,
                         ch: &ChannelMeta,
                         expect_fn: &dyn Fn(&ManifestLawEntry) -> bool|
         -> R<()> {
            let mut seen = vec![false; n_laws];
            let mut prev_last: Option<u32> = None;
            for c in &ch.chunks {
                if (c.frame_len as usize) < FRAME_HEADER_LEN || c.frame_len > MAX_CHUNK_FRAME_BYTES
                {
                    return Err(format!(
                        "segpack {label}: 손상된 frame_len={} (허용 범위 {FRAME_HEADER_LEN}..={MAX_CHUNK_FRAME_BYTES})",
                        c.frame_len
                    ));
                }
                if c.raw_len > MAX_CHUNK_RAW_BYTES {
                    return Err(format!(
                        "segpack {label}: raw_len 상한 초과 ({})",
                        c.raw_len
                    ));
                }
                let end_off = c
                    .pack_offset
                    .checked_add(c.frame_len as u64)
                    .ok_or_else(|| format!("segpack {label}: pack_offset + frame_len 오버플로"))?;
                if c.pack_offset < PACK_HEADER_LEN as u64 || end_off > self.pack_file_len {
                    return Err(format!(
                        "segpack {label}: 청크 프레임 범위({}..{end_off})가 Pack 길이({}B)를 벗어납니다",
                        c.pack_offset, self.pack_file_len
                    ));
                }
                if n_laws == 0 || (c.last_law_idx as usize) >= n_laws {
                    return Err(format!(
                        "segpack {label}: last_law_idx={} >= laws.len()={n_laws}",
                        c.last_law_idx
                    ));
                }
                if let Some(pl) = prev_last {
                    if c.first_law_idx <= pl {
                        return Err(format!(
                            "segpack {label}: 청크 파티션 역전/중첩 ({pl} >= {})",
                            c.first_law_idx
                        ));
                    }
                }
                prev_last = Some(c.last_law_idx);
                for s in &c.spans {
                    let li = s.law_order_idx as usize;
                    if li >= n_laws || s.byte_len == 0 {
                        return Err(format!(
                            "segpack {label}: 유효하지 않은 스팬 (law_idx={li}, byte_len={})",
                            s.byte_len
                        ));
                    }
                    if seen[li] {
                        return Err(format!("segpack {label}: 중복 스팬 감지 (law_idx={li})"));
                    }
                    seen[li] = true;
                }
            }
            for (li, law) in self.laws.iter().enumerate() {
                let want = expect_fn(law);
                if seen[li] != want {
                    return Err(format!(
                        "segpack {label}: 법령 {} (idx={li}) 스팬 존재 불일치 (expected={want}, actual={})",
                        law.law_id, seen[li]
                    ));
                }
            }
            Ok(())
        };

        if self.shard_channels.len() != NUM_SHARD_BUCKETS {
            return Err(format!(
                "segpack: 샤드 채널 개수 불일치 ({} != {NUM_SHARD_BUCKETS})",
                self.shard_channels.len()
            ));
        }
        for (b_idx, ch) in self.shard_channels.iter().enumerate() {
            check_one(&shard_bucket_file_name(b_idx), ch, &|l| {
                l.has_shard_slice(b_idx)
            })?;
        }
        check_one("typing", &self.typing_channel, &|l| l.has_typing_slice)?;
        check_one("penalty", &self.penalty_channel, &|l| l.has_penalty_slice)?;
        check_one("stats", &self.stats_channel, &|_| true)?;
        Ok(())
    }

    /// 디스크의 `_sem_rec_manifest.bin` 과 `_rec_blobs.pack` 쌍을 열어 세대 논스·파일 길이가
    /// 일치하는지까지 원자적으로 검증한다 (`INV-07`). 파일이 없으면 `Ok(None)`, 손상/불일치면 `Err`.
    pub fn save_manifest_only(&self, sem_dir: &Path, zstd_level: i32) -> R<()> {
        let bytes = self.encode_compressed(zstd_level)?;
        atomic_write_file(&sem_dir.join(SEM_REC_MANIFEST_FILE), &bytes)
    }

    pub fn try_load_pair(sem_dir: &Path) -> R<Option<(Self, PathBuf)>> {
        let m_path = sem_dir.join(SEM_REC_MANIFEST_FILE);
        let p_path = sem_dir.join(REC_BLOBS_PACK_FILE);
        let m_file = match File::open(&m_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", m_path.display())),
        };
        let md = m_file
            .metadata()
            .map_err(|e| format!("{}: {e}", m_path.display()))?;
        if !md.is_file() {
            return Err(format!("{}: 정규 파일이 아닙니다", m_path.display()));
        }
        if md.len() > MAX_MANIFEST_FILE_BYTES {
            return Err(format!(
                "{}: 매니페스트 크기 상한 초과 ({}B)",
                m_path.display(),
                md.len()
            ));
        }
        let mut buf = Vec::with_capacity(md.len() as usize);
        m_file
            .take(MAX_MANIFEST_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("{}: {e}", m_path.display()))?;
        let manifest = Self::decode_compressed(&buf)?;

        let mut pf = File::open(&p_path).map_err(|e| {
            format!(
                "{}: 매니페스트와 짝인 Pack 열기 실패: {e}",
                p_path.display()
            )
        })?;
        let p_md = pf
            .metadata()
            .map_err(|e| format!("{}: {e}", p_path.display()))?;
        if !p_md.is_file()
            || p_md.len() != manifest.pack_file_len
            || p_md.len() < PACK_HEADER_LEN as u64
        {
            return Err(format!(
                "{}: Pack 파일 길이 불일치 (expected={}B, actual={}B)",
                p_path.display(),
                manifest.pack_file_len,
                p_md.len()
            ));
        }
        let mut hdr = [0u8; PACK_HEADER_LEN];
        pf.read_exact(&mut hdr)
            .map_err(|e| format!("{}: Pack 헤더 읽기 실패: {e}", p_path.display()))?;
        if &hdr[..8] != PACK_MAGIC {
            return Err(format!("{}: Pack 매직 불일치", p_path.display()));
        }
        let p_ver = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        if p_ver != FORMAT_VERSION {
            return Err(format!("{}: Pack 버전 불일치 ({p_ver})", p_path.display()));
        }
        if hdr[12..28] != manifest.pack_generation_nonce {
            return Err(format!(
                "{}: Pack generation_nonce 가 매니페스트와 어긋납니다 (부분 커밋 감지)",
                p_path.display()
            ));
        }
        Ok(Some((manifest, p_path)))
    }
}

// ---------------------------------------------------------------- Pack Frame Reader & Writer

fn make_tmp_path(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    os.push(format!(".tmp-{}-{seq}", std::process::id()));
    PathBuf::from(os)
}

pub fn atomic_write_file(target: &Path, bytes: &[u8]) -> R<()> {
    let tmp = make_tmp_path(target);
    let res = (|| -> R<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        drop(f);
        fs::rename(&tmp, target)
            .map_err(|e| format!("{} -> {}: {e}", tmp.display(), target.display()))?;
        #[cfg(unix)]
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            if let Ok(df) = File::open(parent) {
                let _ = df.sync_all();
            }
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// `_rec_blobs.pack` 에서 단일 Zstd 청크 프레임을 읽어 비압축 바이트와 `raw_sha256` 무결성을 검증한다.
pub fn read_and_verify_chunk(pack_path: &Path, meta: &ChunkFrameMeta) -> R<Vec<u8>> {
    let mut f = File::open(pack_path).map_err(|e| format!("{}: {e}", pack_path.display()))?;
    read_and_verify_chunk_from_file(&mut f, pack_path, meta)
}

fn validate_chunk_bounds_against_file(f: &File, pack_path: &Path, meta: &ChunkFrameMeta) -> R<()> {
    if (meta.frame_len as usize) < FRAME_HEADER_LEN || meta.frame_len > MAX_CHUNK_FRAME_BYTES {
        return Err(format!(
            "{}: 손상된 frame_len={} (허용 범위 {FRAME_HEADER_LEN}..={MAX_CHUNK_FRAME_BYTES})",
            pack_path.display(),
            meta.frame_len
        ));
    }
    if meta.raw_len > MAX_CHUNK_RAW_BYTES {
        return Err(format!(
            "{}: 청크 raw_len 상한 초과 ({})",
            pack_path.display(),
            meta.raw_len
        ));
    }
    let pack_file_len = f
        .metadata()
        .map_err(|e| format!("{}: metadata: {e}", pack_path.display()))?
        .len();
    let end_off = meta
        .pack_offset
        .checked_add(meta.frame_len as u64)
        .ok_or_else(|| format!("{}: pack_offset + frame_len 오버플로", pack_path.display()))?;
    if meta.pack_offset < PACK_HEADER_LEN as u64 || end_off > pack_file_len {
        return Err(format!(
            "{}: 청크 프레임 범위({}..{end_off})가 Pack 파일 길이({pack_file_len}B)를 벗어납니다",
            pack_path.display(),
            meta.pack_offset
        ));
    }
    Ok(())
}

pub fn read_and_verify_chunk_from_file(
    f: &mut File,
    pack_path: &Path,
    meta: &ChunkFrameMeta,
) -> R<Vec<u8>> {
    validate_chunk_bounds_against_file(f, pack_path, meta)?;
    f.seek(SeekFrom::Start(meta.pack_offset))
        .map_err(|e| format!("{}: seek {}: {e}", pack_path.display(), meta.pack_offset))?;
    let mut frame = vec![0u8; meta.frame_len as usize];
    f.read_exact(&mut frame)
        .map_err(|e| format!("{}: read frame: {e}", pack_path.display()))?;
    if &frame[..8] != FRAME_MAGIC {
        return Err(format!("{}: 청크 매직 손상", pack_path.display()));
    }
    let hdr_raw_len = u32::from_le_bytes(frame[8..12].try_into().unwrap());
    let hdr_comp_len = u32::from_le_bytes(frame[12..16].try_into().unwrap());
    if hdr_raw_len != meta.raw_len
        || FRAME_HEADER_LEN + (hdr_comp_len as usize) != frame.len()
        || frame[16..48] != meta.raw_sha256
    {
        return Err(format!("{}: 청크 프레임 헤더 불일치", pack_path.display()));
    }
    let raw = zstd::bulk::decompress(&frame[FRAME_HEADER_LEN..], meta.raw_len as usize)
        .map_err(|e| format!("{}: zstd 해제 실패: {e}", pack_path.display()))?;
    if raw.len() != meta.raw_len as usize {
        return Err(format!("{}: 해제 크기 불일치", pack_path.display()));
    }
    let digest: [u8; 32] = Sha256::digest(&raw).into();
    if digest != meta.raw_sha256 {
        return Err(format!(
            "{}: 청크 SHA-256 불일치 (손상 감지)",
            pack_path.display()
        ));
    }
    Ok(raw)
}

/// 원시 Zstd 프레임 바이트를 읽되 프레임 헤더(`KLWFRM01`, 길이, `raw_sha256`)가 메타와 100% 일치하는지 검증한다.
/// CoW 재압축 생략 경로에서도 절단·헤더 변조된 프레임을 조용히 승계하지 않는다 (`INV-07`).
fn read_verified_raw_frame_for_cow(
    f: &mut File,
    pack_path: &Path,
    meta: &ChunkFrameMeta,
) -> R<Vec<u8>> {
    validate_chunk_bounds_against_file(f, pack_path, meta)?;
    f.seek(SeekFrom::Start(meta.pack_offset))
        .map_err(|e| format!("{}: seek {}: {e}", pack_path.display(), meta.pack_offset))?;
    let mut frame = vec![0u8; meta.frame_len as usize];
    f.read_exact(&mut frame)
        .map_err(|e| format!("{}: CoW read frame: {e}", pack_path.display()))?;
    if &frame[..8] != FRAME_MAGIC {
        return Err(format!("{}: CoW 청크 매직 손상", pack_path.display()));
    }
    let hdr_raw_len = u32::from_le_bytes(frame[8..12].try_into().unwrap());
    let hdr_comp_len = u32::from_le_bytes(frame[12..16].try_into().unwrap());
    if hdr_raw_len != meta.raw_len
        || FRAME_HEADER_LEN + (hdr_comp_len as usize) != frame.len()
        || frame[16..48] != meta.raw_sha256
    {
        return Err(format!("{}: CoW 청크 헤더 불일치", pack_path.display()));
    }
    Ok(frame)
}

struct PackFrameWriter {
    w: BufWriter<File>,
    offset: u64,
    zstd_level: i32,
}

impl PackFrameWriter {
    fn create(tmp_path: &Path, nonce: &[u8; 16], zstd_level: i32) -> R<Self> {
        let f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp_path)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        let mut w = BufWriter::with_capacity(256 * 1024, f);
        w.write_all(PACK_MAGIC)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        w.write_all(&FORMAT_VERSION.to_le_bytes())
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        w.write_all(nonce)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        Ok(Self {
            w,
            offset: PACK_HEADER_LEN as u64,
            zstd_level,
        })
    }

    fn write_compressed_chunk(
        &mut self,
        raw: &[u8],
        raw_rows: u32,
        first_law_idx: u32,
        last_law_idx: u32,
        spans: Vec<LawSliceSpan>,
    ) -> R<ChunkFrameMeta> {
        if raw.len() as u64 > MAX_CHUNK_RAW_BYTES as u64 {
            return Err(format!(
                "segpack chunk raw size exceeds cap: {}B",
                raw.len()
            ));
        }
        let raw_sha256: [u8; 32] = Sha256::digest(raw).into();
        let comp = zstd::bulk::compress(raw, self.zstd_level)
            .map_err(|e| format!("segpack zstd compress: {e}"))?;
        let frame_len = (FRAME_HEADER_LEN + comp.len()) as u32;
        let pack_offset = self.offset;
        self.w
            .write_all(FRAME_MAGIC)
            .map_err(|e| format!("segpack write: {e}"))?;
        self.w
            .write_all(&(raw.len() as u32).to_le_bytes())
            .map_err(|e| format!("segpack write: {e}"))?;
        self.w
            .write_all(&(comp.len() as u32).to_le_bytes())
            .map_err(|e| format!("segpack write: {e}"))?;
        self.w
            .write_all(&raw_sha256)
            .map_err(|e| format!("segpack write: {e}"))?;
        self.w
            .write_all(&comp)
            .map_err(|e| format!("segpack write: {e}"))?;
        self.offset += frame_len as u64;
        Ok(ChunkFrameMeta {
            pack_offset,
            frame_len,
            raw_len: raw.len() as u32,
            raw_rows,
            raw_sha256,
            first_law_idx,
            last_law_idx,
            spans,
        })
    }

    fn write_raw_cow_frame(
        &mut self,
        raw_frame: &[u8],
        old_meta: &ChunkFrameMeta,
        first_law_idx: u32,
        last_law_idx: u32,
        shifted_spans: Vec<LawSliceSpan>,
    ) -> R<ChunkFrameMeta> {
        let pack_offset = self.offset;
        self.w
            .write_all(raw_frame)
            .map_err(|e| format!("segpack CoW write: {e}"))?;
        self.offset += raw_frame.len() as u64;
        Ok(ChunkFrameMeta {
            pack_offset,
            frame_len: raw_frame.len() as u32,
            raw_len: old_meta.raw_len,
            raw_rows: old_meta.raw_rows,
            raw_sha256: old_meta.raw_sha256,
            first_law_idx,
            last_law_idx,
            spans: shifted_spans,
        })
    }

    fn finish_and_sync(mut self) -> R<u64> {
        self.w.flush().map_err(|e| format!("segpack flush: {e}"))?;
        let file = self
            .w
            .into_inner()
            .map_err(|e| format!("segpack into_inner: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("segpack sync_all: {e}"))?;
        Ok(self.offset)
    }
}

/// 채널 전체를 스트리밍 해제해 `sink` 로 내보내고 전체 SHA-256·행 수·바이트 길이를 교차 검증한다.
pub fn stream_channel_to_writer(
    pack_path: &Path,
    channel: &ChannelMeta,
    mut sink: impl Write,
) -> R<(u64, u64)> {
    if channel.chunks.is_empty() {
        if channel.total_bytes != 0 || channel.total_rows != 0 {
            return Err(format!(
                "{}: 빈 채널 메타 불일치 (bytes={}, rows={})",
                pack_path.display(),
                channel.total_bytes,
                channel.total_rows
            ));
        }
        return Ok((0, 0));
    }
    let mut f = File::open(pack_path).map_err(|e| format!("{}: {e}", pack_path.display()))?;
    let mut hasher = Sha256::new();
    let mut total_bytes: u64 = 0;
    let mut total_rows: u64 = 0;
    for chunk in &channel.chunks {
        let raw = read_and_verify_chunk_from_file(&mut f, pack_path, chunk)?;
        hasher.update(&raw);
        total_bytes += raw.len() as u64;
        total_rows += chunk.raw_rows as u64;
        sink.write_all(&raw)
            .map_err(|e| format!("segpack sink write: {e}"))?;
    }
    let got_sha: [u8; 32] = hasher.finalize().into();
    if total_bytes != channel.total_bytes
        || total_rows != channel.total_rows
        || got_sha != channel.channel_sha256
    {
        return Err(format!(
            "{}: 채널 총합/해시 불일치 (bytes {total_bytes}!={}, rows {total_rows}!={})",
            pack_path.display(),
            channel.total_bytes,
            channel.total_rows
        ));
    }
    Ok((total_rows, total_bytes))
}

/// 기존 채널에서 히트한 법령 집합 `wanted_old_indices` 의 슬라이스만 청크 단위로 한 번씩 해제해 추출한다.
pub fn extract_hit_slices_from_channel(
    old_pack_file: &mut File,
    old_pack_path: &Path,
    old_channel: &ChannelMeta,
    wanted_old_indices: &std::collections::HashSet<u32>,
) -> R<HashMap<u32, (Vec<u8>, u32)>> {
    let mut out: HashMap<u32, (Vec<u8>, u32)> = HashMap::new();
    if wanted_old_indices.is_empty() || old_channel.chunks.is_empty() {
        return Ok(out);
    }
    for chunk in &old_channel.chunks {
        let has_any = chunk
            .spans
            .iter()
            .any(|s| wanted_old_indices.contains(&s.law_order_idx));
        if !has_any {
            continue;
        }
        let raw = read_and_verify_chunk_from_file(old_pack_file, old_pack_path, chunk)?;
        for s in &chunk.spans {
            if wanted_old_indices.contains(&s.law_order_idx) {
                let start = s.rel_offset as usize;
                let end = start
                    .checked_add(s.byte_len as usize)
                    .filter(|&e| e <= raw.len())
                    .ok_or_else(|| {
                        format!(
                            "{}: 스팬 범위 손상 (offset={}, len={}, raw={})",
                            old_pack_path.display(),
                            s.rel_offset,
                            s.byte_len,
                            raw.len()
                        )
                    })?;
                if out
                    .insert(s.law_order_idx, (raw[start..end].to_vec(), s.rows))
                    .is_some()
                {
                    return Err(format!(
                        "{}: 동일 법령(old_idx={}) 중복 스팬 감지",
                        old_pack_path.display(),
                        s.law_order_idx
                    ));
                }
            }
        }
    }
    Ok(out)
}

/// 법령 순서 `0..num_laws` 의 슬라이스 공급자로부터 단일 채널을 빌드하거나 `<10%` CoW 병합으로 기록한다.
/// 동시에 `sink` 가 주어지면 최종 비압축 바이트를 법령 순서 그대로 스트리밍 출력한다 (`0-Diff`).
#[allow(clippy::too_many_arguments)]
fn build_or_cow_merge_channel<'a>(
    pack_writer: &mut PackFrameWriter,
    num_laws: usize,
    plan: &'a [LawMergeSource],
    old_pack: Option<(&mut File, &Path, &ChannelMeta)>,
    allow_cow: bool,
    target_chunk_bytes: usize,
    mut hit_expects_slice_fn: impl FnMut(&ManifestLawEntry) -> bool,
    mut fresh_slice_fn: impl FnMut(usize, &'a FreshLawPackData) -> Option<(&'a [u8], u32)>,
    mut sink: Option<&mut dyn Write>,
    stats: &mut PackMergeStats,
) -> R<ChannelMeta>
where
    LawMergeSource: 'a,
{
    if num_laws == 0 {
        return Ok(ChannelMeta::empty());
    }
    let target_cap = target_chunk_bytes.max(1);
    let mut channel_hasher = Sha256::new();
    let mut total_bytes: u64 = 0;
    let mut total_rows: u64 = 0;
    let mut out_chunks: Vec<ChunkFrameMeta> = Vec::new();

    // old_first_law_idx -> chunk index 매핑 (연속 파티션 CoW 매칭용)
    let mut old_chunks_by_first: HashMap<u32, usize> = HashMap::new();
    if allow_cow {
        if let Some((_, _, old_ch)) = &old_pack {
            for (ci, c) in old_ch.chunks.iter().enumerate() {
                old_chunks_by_first.insert(c.first_law_idx, ci);
            }
        }
    }

    // CoW 로 건너뛰지 못하는 구간의 히트 법령 슬라이스만 모아서 한 번에 추출하기 위해 먼저 CoW 재사용 계획을 세운다.
    enum SegmentPlan {
        CowReuse {
            old_chunk_idx: usize,
            new_first: u32,
            new_last: u32,
        },
        RebuildRange {
            new_first: usize,
            new_last: usize,
        },
    }

    let mut seg_plans: Vec<SegmentPlan> = Vec::new();
    let mut cur = 0usize;
    while cur < num_laws {
        let mut matched_cow = None;
        if allow_cow {
            if let (LawMergeSource::Hit { old_order_idx, .. }, Some((_, _, old_ch))) =
                (&plan[cur], &old_pack)
            {
                if let Some(&ci) = old_chunks_by_first.get(old_order_idx) {
                    let oc = &old_ch.chunks[ci];
                    let span_len = (oc.last_law_idx - oc.first_law_idx) as usize + 1;
                    if cur + span_len <= num_laws {
                        let all_match = (0..span_len).all(|k| {
                            matches!(
                                plan[cur + k],
                                LawMergeSource::Hit { old_order_idx: oi, .. }
                                    if oi == oc.first_law_idx + k as u32
                            )
                        });
                        if all_match {
                            matched_cow =
                                Some((ci, cur as u32, (cur + span_len - 1) as u32, span_len));
                        }
                    }
                }
            }
        }
        if let Some((ci, nf, nl, adv)) = matched_cow {
            seg_plans.push(SegmentPlan::CowReuse {
                old_chunk_idx: ci,
                new_first: nf,
                new_last: nl,
            });
            cur += adv;
        } else {
            match seg_plans.last_mut() {
                Some(SegmentPlan::RebuildRange { new_last, .. }) => *new_last = cur,
                _ => seg_plans.push(SegmentPlan::RebuildRange {
                    new_first: cur,
                    new_last: cur,
                }),
            }
            cur += 1;
        }
    }

    // RebuildRange 에 속한 히트 법령들의 기존 슬라이스만 기존 Pack 에서 필요한 청크만 열어 추출한다.
    let mut wanted_hits = std::collections::HashSet::new();
    for sp in &seg_plans {
        if let SegmentPlan::RebuildRange {
            new_first,
            new_last,
        } = sp
        {
            for item in &plan[*new_first..=*new_last] {
                if let LawMergeSource::Hit { old_order_idx, .. } = item {
                    wanted_hits.insert(*old_order_idx);
                }
            }
        }
    }

    let mut old_pack = old_pack;
    let extracted_hits = match old_pack.as_mut() {
        Some((f, p, ch)) if !wanted_hits.is_empty() => {
            extract_hit_slices_from_channel(*f, *p, *ch, &wanted_hits)?
        }
        _ => HashMap::new(),
    };

    for sp in seg_plans {
        match sp {
            SegmentPlan::CowReuse {
                old_chunk_idx,
                new_first,
                new_last,
            } => {
                let (old_f, old_p, old_ch) = old_pack.as_mut().expect("CowReuse requires old_pack");
                let oc = &old_ch.chunks[old_chunk_idx];
                // sink 가 있으면 출력 파일에도 써야 하므로 청크 해제를 1회 수행하되,
                // 새 Pack 에는 재압축을 완전히 생략하고 검증된 원시 Zstd 프레임 바이트를 그대로 CoW 복사한다!
                let raw_frame = read_verified_raw_frame_for_cow(*old_f, *old_p, oc)?;
                let raw =
                    zstd::bulk::decompress(&raw_frame[FRAME_HEADER_LEN..], oc.raw_len as usize)
                        .map_err(|e| {
                            format!("{}: CoW zstd 검증 해제 실패: {e}", old_p.display())
                        })?;
                let got_sha: [u8; 32] = Sha256::digest(&raw).into();
                if raw.len() != oc.raw_len as usize || got_sha != oc.raw_sha256 {
                    return Err(format!("{}: CoW 청크 무결성 불일치", old_p.display()));
                }
                channel_hasher.update(&raw);
                total_bytes += raw.len() as u64;
                total_rows += oc.raw_rows as u64;
                if let Some(w) = sink.as_deref_mut() {
                    w.write_all(&raw)
                        .map_err(|e| format!("segpack sink write: {e}"))?;
                }
                let shifted_spans: Vec<LawSliceSpan> = oc
                    .spans
                    .iter()
                    .map(|s| LawSliceSpan {
                        law_order_idx: new_first + (s.law_order_idx - oc.first_law_idx),
                        rel_offset: s.rel_offset,
                        byte_len: s.byte_len,
                        rows: s.rows,
                    })
                    .collect();
                let cm = pack_writer.write_raw_cow_frame(
                    &raw_frame,
                    oc,
                    new_first,
                    new_last,
                    shifted_spans,
                )?;
                out_chunks.push(cm);
                stats.cow_reused_chunks += 1;
            }
            SegmentPlan::RebuildRange {
                new_first,
                new_last,
            } => {
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk_rows: u32 = 0;
                let mut spans: Vec<LawSliceSpan> = Vec::new();
                let mut part_start: Option<u32> = None;

                for idx in new_first..=new_last {
                    let slice_opt: Option<(&[u8], u32)> = match &plan[idx] {
                        LawMergeSource::Hit {
                            old_order_idx,
                            updated_entry,
                        } => {
                            let expect_nonempty = hit_expects_slice_fn(updated_entry);
                            match (expect_nonempty, extracted_hits.get(old_order_idx)) {
                                (true, Some((b, r))) if !b.is_empty() => Some((b.as_slice(), *r)),
                                (false, None) => None,
                                (true, _) => {
                                    return Err(format!(
                                        "segpack: 히트 법령 {} (old_idx={old_order_idx}) 의 채널 슬라이스 스팬이 누락되었습니다",
                                        updated_entry.law_id
                                    ));
                                }
                                (false, Some(_)) => {
                                    return Err(format!(
                                        "segpack: 히트 법령 {} (old_idx={old_order_idx}) 에 예기치 않은 슬라이스 스팬이 존재합니다",
                                        updated_entry.law_id
                                    ));
                                }
                            }
                        }
                        LawMergeSource::Fresh(fresh) => fresh_slice_fn(idx, fresh),
                    };

                    if let Some((bytes, _rows)) = slice_opt {
                        if !bytes.is_empty()
                            && !buf.is_empty()
                            && buf.len() + bytes.len() > target_cap
                        {
                            // 이전 법령(idx - 1)까지를 하나의 청크로 확정
                            let ps = part_start.unwrap_or(idx as u32);
                            let pe = (idx - 1) as u32;
                            let cm = pack_writer.write_compressed_chunk(
                                &buf,
                                chunk_rows,
                                ps,
                                pe,
                                std::mem::take(&mut spans),
                            )?;
                            out_chunks.push(cm);
                            stats.rebuilt_chunks += 1;
                            buf.clear();
                            chunk_rows = 0;
                            part_start = None;
                        }
                    }

                    if part_start.is_none() {
                        part_start = Some(idx as u32);
                    }

                    if let Some((bytes, rows)) = slice_opt {
                        if !bytes.is_empty() {
                            channel_hasher.update(bytes);
                            total_bytes += bytes.len() as u64;
                            total_rows += rows as u64;
                            if let Some(w) = sink.as_deref_mut() {
                                w.write_all(bytes)
                                    .map_err(|e| format!("segpack sink write: {e}"))?;
                            }
                            let rel_offset = buf.len() as u32;
                            buf.extend_from_slice(bytes);
                            chunk_rows += rows;
                            spans.push(LawSliceSpan {
                                law_order_idx: idx as u32,
                                rel_offset,
                                byte_len: bytes.len() as u32,
                                rows,
                            });
                        }
                    }
                }

                // 남은 파티션 플러시 (바이트가 비어 있어도 비어 있지 않은 버퍼가 있으면 기록;
                // 전체 구간이 0바이트였으면 불필요한 빈 프레임을 만들지 않되, 직전 청크의 last_law_idx 를 확장해 파티션 연속성 보존!)
                if !buf.is_empty() {
                    let ps = part_start.unwrap_or(new_first as u32);
                    let cm = pack_writer.write_compressed_chunk(
                        &buf,
                        chunk_rows,
                        ps,
                        new_last as u32,
                        spans,
                    )?;
                    out_chunks.push(cm);
                    stats.rebuilt_chunks += 1;
                } else if let Some(prev) = out_chunks.last_mut() {
                    // 뒤따르는 0바이트 법령들도 직전 청크의 파티션 범위에 포함시켜 다음 실행의 CoW 경계가 끊기지 않게 한다.
                    if prev.last_law_idx < new_last as u32 {
                        prev.last_law_idx = new_last as u32;
                    }
                }
            }
        }
    }

    Ok(ChannelMeta {
        total_bytes,
        total_rows,
        channel_sha256: channel_hasher.finalize().into(),
        chunks: out_chunks,
    })
}

pub struct CommitPackInputs<'a> {
    pub sem_dir: &'a Path,
    pub code_build_sig: String,
    pub sem_version: &'a str,
    pub rec_ver_sig: Vec<u8>,
    pub json_style: u8,
    pub np_enabled: bool,
    pub knp_env_sig: String,
    pub extra_ord_deleg_sig: String,
    pub line_scan_cache: Vec<CachedLawLineScan>,
    pub plan: &'a [LawMergeSource],
    pub old_state: Option<(&'a SemRecManifest, &'a Path)>,
    pub allow_cow: bool,
    pub opts: PackBuildOptions,
    /// 샤드 디렉터리(`sd`)가 주어지면 병합과 동시에 `{kind}-{nn:02}.jsonl` 파일을 직접 스트리밍 생성한다.
    pub shards_out_dir: Option<&'a Path>,
    pub typing_sink: Option<&'a mut dyn Write>,
    pub penalty_sink: Option<&'a mut dyn Write>,
    pub cached_coverage_base_json: Option<Vec<u8>>,
    pub cached_penalty_stats_json: Option<Vec<u8>>,
    pub cached_junyong: Option<CachedJunyongSnapshot>,
}

pub struct CommitPackOutcome {
    pub manifest: SemRecManifest,
    pub stats: PackMergeStats,
    /// 생성된 샤드 파일별 `(file_name, sha256_hex, rows, byte_len)`
    pub written_shards: Vec<(String, String, u64, u64)>,
}

fn sha256_hex(d: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// 새 `_rec_blobs.pack` 과 `_sem_rec_manifest.bin` 을 임시 파일에 기록·`sync_all` 후 원자적으로 교체한다 (`INV-07`).
pub fn commit_manifest_and_pack(inp: CommitPackInputs<'_>) -> R<CommitPackOutcome> {
    let num_laws = inp.plan.len();
    let nonce = next_generation_nonce();
    let pack_target = inp.sem_dir.join(REC_BLOBS_PACK_FILE);
    let manifest_target = inp.sem_dir.join(SEM_REC_MANIFEST_FILE);
    let pack_tmp = make_tmp_path(&pack_target);

    let mut stats = PackMergeStats {
        used_cow: inp.allow_cow && inp.old_state.is_some(),
        ..Default::default()
    };

    // Fresh 법령별 샤드 슬라이스 빠른 조회를 위해 버킷별 맵을 인덱싱한다.
    let mut fresh_bucket_lookup: Vec<HashMap<usize, (usize, u32)>> = Vec::with_capacity(num_laws);
    let mut encoded_fresh_stats: Vec<Option<Vec<u8>>> = Vec::with_capacity(num_laws);
    for item in inp.plan {
        match item {
            LawMergeSource::Hit { .. } => {
                fresh_bucket_lookup.push(HashMap::new());
                encoded_fresh_stats.push(None);
            }
            LawMergeSource::Fresh(f) => {
                let mut m = HashMap::with_capacity(f.shard_slices.len());
                for (si, &(b_idx, _, rows)) in f.shard_slices.iter().enumerate() {
                    m.insert(b_idx, (si, rows));
                }
                fresh_bucket_lookup.push(m);
                encoded_fresh_stats.push(Some(f.stats_blob.encode()));
            }
        }
    }

    let mut old_file_opt: Option<File> = match inp.old_state {
        Some((_, old_p)) => {
            Some(File::open(old_p).map_err(|e| format!("{}: {e}", old_p.display()))?)
        }
        None => None,
    };

    let build_res = (|| -> R<(
        u64,
        Vec<ChannelMeta>,
        ChannelMeta,
        ChannelMeta,
        ChannelMeta,
        Vec<(String, String, u64, u64)>,
    )> {
        let mut pw = PackFrameWriter::create(&pack_tmp, &nonce, inp.opts.zstd_level)?;
        let mut shard_channels = Vec::with_capacity(NUM_SHARD_BUCKETS);
        let mut written_shards = Vec::new();

        for b_idx in 0..NUM_SHARD_BUCKETS {
            // 이 버킷에 출력할 바이트가 있는지 여부를 스트리밍 중에 지연 파일 생성으로 처리해 빈 샤드 파일을 만들지 않는다!
            struct LazyShardFile<'d> {
                dir: &'d Path,
                file_name: String,
                writer: Option<BufWriter<File>>,
            }
            impl Write for LazyShardFile<'_> {
                fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                    if buf.is_empty() {
                        return Ok(0);
                    }
                    if self.writer.is_none() {
                        let f = File::create(self.dir.join(&self.file_name))?;
                        self.writer = Some(BufWriter::with_capacity(64 * 1024, f));
                    }
                    self.writer.as_mut().unwrap().write(buf)
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    if let Some(w) = self.writer.as_mut() {
                        w.flush()
                    } else {
                        Ok(())
                    }
                }
            }

            let file_name = shard_bucket_file_name(b_idx);
            let mut lazy_sink = inp.shards_out_dir.map(|dir| LazyShardFile {
                dir,
                file_name: file_name.clone(),
                writer: None,
            });

            let old_arg = match (&mut old_file_opt, inp.old_state) {
                (Some(of), Some((om, op))) => Some((of, op, &om.shard_channels[b_idx])),
                _ => None,
            };

            let ch = build_or_cow_merge_channel(
                &mut pw,
                num_laws,
                inp.plan,
                old_arg,
                stats.used_cow,
                inp.opts.target_chunk_bytes,
                |ent| ent.has_shard_slice(b_idx),
                |law_idx, fresh| {
                    fresh_bucket_lookup[law_idx]
                        .get(&b_idx)
                        .map(|&(si, rows)| (fresh.shard_slices[si].1.as_slice(), rows))
                },
                lazy_sink.as_mut().map(|s| s as &mut dyn Write),
                &mut stats,
            )?;

            if let Some(mut ls) = lazy_sink {
                ls.flush().map_err(|e| format!("shard flush: {e}"))?;
                if ls.writer.is_some() {
                    written_shards.push((
                        file_name,
                        sha256_hex(&ch.channel_sha256),
                        ch.total_rows,
                        ch.total_bytes,
                    ));
                }
            }
            shard_channels.push(ch);
        }

        let old_typing = match (&mut old_file_opt, inp.old_state) {
            (Some(of), Some((om, op))) => Some((of, op, &om.typing_channel)),
            _ => None,
        };
        let typing_channel = build_or_cow_merge_channel(
            &mut pw,
            num_laws,
            inp.plan,
            old_typing,
            stats.used_cow,
            inp.opts.target_chunk_bytes,
            |ent| ent.has_typing_slice,
            |_, fresh| {
                if fresh.typing_bytes.is_empty() {
                    None
                } else {
                    Some((fresh.typing_bytes.as_slice(), fresh.typing_rows))
                }
            },
            inp.typing_sink,
            &mut stats,
        )?;

        let old_penalty = match (&mut old_file_opt, inp.old_state) {
            (Some(of), Some((om, op))) => Some((of, op, &om.penalty_channel)),
            _ => None,
        };
        let penalty_channel = build_or_cow_merge_channel(
            &mut pw,
            num_laws,
            inp.plan,
            old_penalty,
            stats.used_cow,
            inp.opts.target_chunk_bytes,
            |ent| ent.has_penalty_slice,
            |_, fresh| {
                if fresh.penalty_bytes.is_empty() {
                    None
                } else {
                    Some((fresh.penalty_bytes.as_slice(), fresh.penalty_rows))
                }
            },
            inp.penalty_sink,
            &mut stats,
        )?;

        let old_stats = match (&mut old_file_opt, inp.old_state) {
            (Some(of), Some((om, op))) => Some((of, op, &om.stats_channel)),
            _ => None,
        };
        let stats_channel = build_or_cow_merge_channel(
            &mut pw,
            num_laws,
            inp.plan,
            old_stats,
            stats.used_cow,
            inp.opts.target_chunk_bytes,
            |_| true,
            |law_idx, _| {
                encoded_fresh_stats[law_idx]
                    .as_deref()
                    .map(|b| (b, 1u32))
            },
            None,
            &mut stats,
        )?;

        let pack_file_len = pw.finish_and_sync()?;
        Ok((
            pack_file_len,
            shard_channels,
            typing_channel,
            penalty_channel,
            stats_channel,
            written_shards,
        ))
    })();

    // Windows 호환 및 파일 디스크립터 해제를 위해 rename 전 반드시 기존 Pack 파일 핸들을 닫는다.
    drop(old_file_opt);

    let (
        pack_file_len,
        shard_channels,
        typing_channel,
        penalty_channel,
        stats_channel,
        written_shards,
    ) = match build_res {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_file(&pack_tmp);
            return Err(e);
        }
    };

    let laws: Vec<ManifestLawEntry> = inp
        .plan
        .iter()
        .map(|src| match src {
            LawMergeSource::Hit { updated_entry, .. } => updated_entry.clone(),
            LawMergeSource::Fresh(f) => {
                let mut ent = f.entry.clone();
                ent.shard_presence_bitmap = [0u64; 4];
                for &(b_idx, ref bytes, _) in &f.shard_slices {
                    if !bytes.is_empty() {
                        ent.set_shard_present(b_idx);
                    }
                }
                ent.has_typing_slice = !f.typing_bytes.is_empty();
                ent.has_penalty_slice = !f.penalty_bytes.is_empty();
                ent
            }
        })
        .collect();

    let manifest = SemRecManifest {
        pack_generation_nonce: nonce,
        pack_file_len,
        code_build_sig: inp.code_build_sig,
        sem_version: inp.sem_version.to_string(),
        rec_ver_sig: inp.rec_ver_sig,
        json_style: inp.json_style,
        np_enabled: inp.np_enabled,
        knp_env_sig: inp.knp_env_sig,
        extra_ord_deleg_sig: inp.extra_ord_deleg_sig,
        line_scan_cache: inp.line_scan_cache,
        laws,
        shard_channels,
        typing_channel,
        penalty_channel,
        stats_channel,
        cached_coverage_base_json: inp.cached_coverage_base_json,
        cached_penalty_stats_json: inp.cached_penalty_stats_json,
        cached_junyong: inp.cached_junyong,
    };

    let manifest_bytes = match manifest.encode_compressed(inp.opts.zstd_level) {
        Ok(b) => b,
        Err(e) => {
            let _ = fs::remove_file(&pack_tmp);
            return Err(e);
        }
    };

    if let Err(e) = fs::rename(&pack_tmp, &pack_target) {
        let _ = fs::remove_file(&pack_tmp);
        return Err(format!(
            "{} -> {}: {e}",
            pack_tmp.display(),
            pack_target.display()
        ));
    }
    atomic_write_file(&manifest_target, &manifest_bytes)?;

    Ok(CommitPackOutcome {
        manifest,
        stats,
        written_shards,
    })
}

/// 100% 캐시 적중 시 `_rec_blobs.pack` 의 256개 샤드 버킷 채널을 단일 파일 핸들로 순차/스트리밍 해제해
/// `shards_out_dir` 에 비어 있지 않은 `{kind}-{nn:02}.jsonl` 파일들을 생성하고 `(file_name, sha256_hex, rows, byte_len)` 을 반환한다.
pub fn stream_all_shards_from_pack(
    pack_path: &Path,
    shard_channels: &[ChannelMeta],
    shards_out_dir: &Path,
) -> R<Vec<(String, String, u64, u64)>> {
    if shard_channels.len() != NUM_SHARD_BUCKETS {
        return Err(format!(
            "{}: 샤드 채널 수 불일치 ({} != {NUM_SHARD_BUCKETS})",
            pack_path.display(),
            shard_channels.len()
        ));
    }
    let mut pack_f = File::open(pack_path).map_err(|e| format!("{}: {e}", pack_path.display()))?;
    let mut written = Vec::new();
    for (b_idx, ch) in shard_channels.iter().enumerate() {
        if ch.chunks.is_empty() {
            if ch.total_bytes != 0 || ch.total_rows != 0 {
                return Err(format!(
                    "{}: 빈 샤드 채널 {b_idx} 메타 불일치",
                    pack_path.display()
                ));
            }
            continue;
        }
        let file_name = shard_bucket_file_name(b_idx);
        let out_path = shards_out_dir.join(&file_name);
        let out_f = File::create(&out_path).map_err(|e| format!("{}: {e}", out_path.display()))?;
        let mut out_w = BufWriter::with_capacity(64 * 1024, out_f);
        let mut hasher = Sha256::new();
        let mut total_bytes: u64 = 0;
        let mut total_rows: u64 = 0;
        for chunk in &ch.chunks {
            let raw = read_and_verify_chunk_from_file(&mut pack_f, pack_path, chunk)?;
            hasher.update(&raw);
            total_bytes += raw.len() as u64;
            total_rows += chunk.raw_rows as u64;
            out_w
                .write_all(&raw)
                .map_err(|e| format!("{}: {e}", out_path.display()))?;
        }
        out_w
            .flush()
            .map_err(|e| format!("{}: {e}", out_path.display()))?;
        let got_sha: [u8; 32] = hasher.finalize().into();
        if total_bytes != ch.total_bytes
            || total_rows != ch.total_rows
            || got_sha != ch.channel_sha256
        {
            return Err(format!(
                "{}: 샤드 채널 {file_name} 총합/해시 불일치",
                pack_path.display()
            ));
        }
        if total_bytes > 0 {
            written.push((file_name, sha256_hex(&got_sha), total_rows, total_bytes));
        } else {
            let _ = fs::remove_file(&out_path);
        }
    }
    Ok(written)
}

/// 기존 Pack 의 `stats_channel` 에서 히트한 법령들의 `LawStatsBlob` 만 복원한다.
pub fn load_hit_stats_blobs(
    pack_path: &Path,
    stats_channel: &ChannelMeta,
    wanted_old_indices: &std::collections::HashSet<u32>,
) -> R<HashMap<u32, LawStatsBlob>> {
    if wanted_old_indices.is_empty() {
        return Ok(HashMap::new());
    }
    let mut f = File::open(pack_path).map_err(|e| format!("{}: {e}", pack_path.display()))?;
    let raw_map =
        extract_hit_slices_from_channel(&mut f, pack_path, stats_channel, wanted_old_indices)?;
    for &want_idx in wanted_old_indices {
        if !raw_map.contains_key(&want_idx) {
            return Err(format!(
                "{}: stats_channel 에서 히트 법령(old_idx={want_idx}) 스팬이 누락되었습니다",
                pack_path.display()
            ));
        }
    }
    let mut out = HashMap::with_capacity(raw_map.len());
    for (idx, (bytes, _)) in raw_map {
        out.insert(idx, LawStatsBlob::decode(&bytes)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// #2: 줄 스캔 캐시는 법령 정체성 `record_id`를 함께 저장·복원하고,
    /// 해시 모양이 깨진 캐시는 침묵 복원하지 않고 거부한다(음성 대조).
    #[test]
    fn line_scan_cache_roundtrips_record_id_and_rejects_malformed_hash() {
        let record_id =
            "68110ca5816417f6145313ddf80d18d1f4b4ad4636b9e5c4e3a710089bfbd68b".to_string();
        let manifest = |rid: String| SemRecManifest {
            pack_generation_nonce: [7; 16],
            pack_file_len: 28,
            code_build_sig: "csig".into(),
            sem_version: "v1".into(),
            rec_ver_sig: b"rv1".to_vec(),
            json_style: 0,
            np_enabled: false,
            knp_env_sig: "k0".into(),
            extra_ord_deleg_sig: String::new(),
            line_scan_cache: vec![CachedLawLineScan {
                line_sha256: [3; 32],
                record_id: rid,
                law_id: "L1".into(),
                name: Some("시험법".into()),
                kind: Some("법률".into()),
                context: false,
                volatile: false,
                law_sha256_sig: vec![],
                law_input_sig: String::new(),
                ord_result: Ok(vec![]),
                pre_ctx: Err("context law".into()),
            }],
            laws: vec![],
            shard_channels: vec![ChannelMeta::empty(); NUM_SHARD_BUCKETS],
            typing_channel: ChannelMeta::empty(),
            penalty_channel: ChannelMeta::empty(),
            stats_channel: ChannelMeta::empty(),
            cached_coverage_base_json: None,
            cached_penalty_stats_json: None,
            cached_junyong: None,
        };
        let enc = manifest(record_id.clone()).encode_compressed(1).unwrap();
        let dec = SemRecManifest::decode_compressed(&enc).unwrap();
        assert_eq!(dec.line_scan_cache.len(), 1);
        assert_eq!(
            dec.line_scan_cache[0].record_id, record_id,
            "캐시 복원 정체성이 원본과 다르다"
        );
        assert_eq!(dec.line_scan_cache[0].law_id, "L1");
        for bad in ["", "xyz", &"g".repeat(64)] {
            let enc = manifest(bad.to_string()).encode_compressed(1).unwrap();
            let err = SemRecManifest::decode_compressed(&enc)
                .expect_err("깨진 record_id 캐시는 거부해야 한다");
            assert!(err.contains("record_id"), "unexpected error: {err}");
        }
    }

    #[test]
    fn precomputed_law_ctx_matches_recpkl_ctx_sig_across_statute_and_case_variants() {
        let mut chains = serde_json::Map::new();
        chains.insert("L_SUB".into(), json!(["건축법", "공무원보수규정"]));
        let od = crate::rec::ord_deleg_from_names(["건축법".to_string()].into())
            .map(std::sync::Arc::new);

        let samples = vec![
            json!({
                "id": "L_ACT",
                "name": "건축법",
                "kind": "법률",
                "articles": [
                    {"code": 1000, "title": "목적", "text": "제1조(목적) 목적이다.", "paras": []},
                    {"code": 2000, "title": "적용범위", "text": "제2조 적용한다.", "paras": []}
                ]
            }),
            json!({
                "id": "L_SUB",
                "name": "공무원보수규정",
                "kind": "대통령령",
                "articles": [
                    {"code": 1000, "title": "목적", "text": "「국가공무원법」에 따라 정한다.", "paras": []}
                ]
            }),
            json!({
                "id": "L_ORD",
                "name": "서울특별시 건축 조례",
                "kind": "조례",
                "org": "서울특별시",
                "expired": [[1000, 0, 0, [2024, 12, 31], true]],
                "articles": [
                    {"code": 1000, "title": "신고", "text": "주민은 신고해야 한다.", "paras": []}
                ]
            }),
            json!({
                "id": "TERM_1",
                "name": "용어 문서",
                "kind": "용어",
                "doc": "lstrm",
                "level": 9,
                "fams": ["갑법", "을법", "갑법", ""],
                "articles": []
            }),
            json!({
                "id": "PREC_1",
                "name": "판례 2025다1",
                "kind": "판례",
                "doc": "prec",
                "level": 9,
                "case_atom": "사안:1",
                "fams": ["갑법", "을법"],
                "articles": []
            }),
        ];

        for law in &samples {
            let pre = PrecomputedLawCtx::from_law(law).expect("PrecomputedLawCtx");
            for ch_opt in [None, Some(&chains)] {
                for od_opt in [None, od.as_ref()] {
                    let expected = crate::recpkl::ctx_sig(law, ch_opt, od_opt).unwrap();
                    let actual = pre.eval_ctx_sig(ch_opt, od_opt);
                    assert_eq!(actual, expected, "mismatch for law {}", law["id"]);
                }
            }
        }
    }

    #[test]
    fn segpack_roundtrip_cow_chunk_reuse_and_corruption_detection() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_rec_segpack_test_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let shards1 = dir.join("shards1");
        let shards2 = dir.join("shards2");
        fs::create_dir_all(&shards1).unwrap();
        fs::create_dir_all(&shards2).unwrap();

        let make_fresh = |i: usize, val: u32| -> FreshLawPackData {
            let lid = format!("L{i:03}");
            let line = format!("{{\"law\":\"{lid}\",\"v\":{val}}}\n").into_bytes();
            let b_idx = shard_bucket_index("norm", (i % 4) as u32).unwrap();
            FreshLawPackData {
                entry: ManifestLawEntry {
                    law_id: lid.clone(),
                    law_sha256_sig: vec![i as u8],
                    ctx_sig_bytes: vec![1, 2],
                    law_input_sig: format!("sig_{i}_{val}"),
                    knp_sig: LawKnpSig::default(),
                    sem_sha256_hex: "aa".repeat(32),
                    sem_rows: 1,
                    sem_byte_len: 32,
                    sem_stamp: SemFileStamp {
                        byte_len: 32,
                        mtime_sec: 100,
                        mtime_nsec: 1,
                        ctime_sec: 100,
                        ctime_nsec: 1,
                        dev: 1,
                        ino: i as u64 + 1,
                    },
                    shard_presence_bitmap: [0; 4],
                    has_typing_slice: true,
                    has_penalty_slice: false,
                },
                shard_slices: vec![(b_idx, line, 1)],
                typing_bytes: format!("{{\"t\":\"{lid}\",\"v\":{val}}}\n").into_bytes(),
                typing_rows: 1,
                penalty_bytes: Vec::new(),
                penalty_rows: 0,
                stats_blob: LawStatsBlob {
                    st_json_bytes: b"{}".to_vec(),
                    expired_counts: [0; 5],
                    penalty_counter_pairs: vec![],
                },
            }
        };

        // 작은 target_chunk_bytes(64B)로 20건 법령을 다중 청크로 커밋
        let opts = PackBuildOptions {
            target_chunk_bytes: 64,
            zstd_level: 1,
        };
        let plan1: Vec<LawMergeSource> = (0..20)
            .map(|i| LawMergeSource::Fresh(Box::new(make_fresh(i, 1))))
            .collect();
        let mut typ1 = Vec::new();
        let out1 = commit_manifest_and_pack(CommitPackInputs {
            sem_dir: &dir,
            code_build_sig: "code_sig_1".into(),
            sem_version: "v1",
            rec_ver_sig: b"rv1".to_vec(),
            json_style: 0,
            np_enabled: false,
            knp_env_sig: "knp0".into(),
            extra_ord_deleg_sig: String::new(),
            line_scan_cache: vec![],
            plan: &plan1,
            old_state: None,
            allow_cow: false,
            opts,
            shards_out_dir: Some(&shards1),
            typing_sink: Some(&mut typ1),
            penalty_sink: None,
            cached_coverage_base_json: Some(b"{\"units\":20}".to_vec()),
            cached_penalty_stats_json: None,
            cached_junyong: None,
        })
        .unwrap();
        assert!(!out1.stats.used_cow);

        let (loaded1, pack_p) = SemRecManifest::try_load_pair(&dir).unwrap().unwrap();
        assert_eq!(loaded1.laws.len(), 20);

        // 20건 중 1건(5% < 10%)인 L019 만 변경해 CoW 병합 실행 -> 앞쪽 클린 청크들이 CoW 재사용되어야 함!
        let mut plan2: Vec<LawMergeSource> = (0..19)
            .map(|i| LawMergeSource::Hit {
                old_order_idx: i as u32,
                updated_entry: loaded1.laws[i].clone(),
            })
            .collect();
        plan2.push(LawMergeSource::Fresh(Box::new(make_fresh(19, 999))));

        let mut typ2 = Vec::new();
        let out2 = commit_manifest_and_pack(CommitPackInputs {
            sem_dir: &dir,
            code_build_sig: "code_sig_1".into(),
            sem_version: "v1",
            rec_ver_sig: b"rv1".to_vec(),
            json_style: 0,
            np_enabled: false,
            knp_env_sig: "knp0".into(),
            extra_ord_deleg_sig: String::new(),
            line_scan_cache: vec![],
            plan: &plan2,
            old_state: Some((&loaded1, &pack_p)),
            allow_cow: true,
            opts,
            shards_out_dir: Some(&shards2),
            typing_sink: Some(&mut typ2),
            penalty_sink: None,
            cached_coverage_base_json: None,
            cached_penalty_stats_json: None,
            cached_junyong: None,
        })
        .unwrap();
        assert!(out2.stats.used_cow);
        assert!(
            out2.stats.cow_reused_chunks > 0,
            "CoW should reuse clean chunks without recompression"
        );

        // 콜드 기준선(처음부터 0..19 + 수정된 19 로 만든 산출물)과 바이트 0-Diff 검증
        let dir_cold = dir.join("cold");
        let shards_cold = dir_cold.join("shards");
        fs::create_dir_all(&shards_cold).unwrap();
        let mut plan_cold: Vec<LawMergeSource> = (0..19)
            .map(|i| LawMergeSource::Fresh(Box::new(make_fresh(i, 1))))
            .collect();
        plan_cold.push(LawMergeSource::Fresh(Box::new(make_fresh(19, 999))));
        let mut typ_cold = Vec::new();
        commit_manifest_and_pack(CommitPackInputs {
            sem_dir: &dir_cold,
            code_build_sig: "code_sig_1".into(),
            sem_version: "v1",
            rec_ver_sig: b"rv1".to_vec(),
            json_style: 0,
            np_enabled: false,
            knp_env_sig: "knp0".into(),
            extra_ord_deleg_sig: String::new(),
            line_scan_cache: vec![],
            plan: &plan_cold,
            old_state: None,
            allow_cow: false,
            opts,
            shards_out_dir: Some(&shards_cold),
            typing_sink: Some(&mut typ_cold),
            penalty_sink: None,
            cached_coverage_base_json: None,
            cached_penalty_stats_json: None,
            cached_junyong: None,
        })
        .unwrap();

        assert_eq!(
            typ2, typ_cold,
            "CoW typing stream must be byte 0-Diff vs cold"
        );
        for sno in 0..4 {
            let fnm = format!("norm-{sno:02}.jsonl");
            assert_eq!(
                fs::read(shards2.join(&fnm)).unwrap(),
                fs::read(shards_cold.join(&fnm)).unwrap(),
                "CoW shard {fnm} must be byte 0-Diff vs cold"
            );
        }

        // 음성 대조: Pack 파일 끝 1바이트 손상 시 stream_channel_to_writer 가 즉시 오류를 반환해야 함
        let (loaded2, pack_p2) = SemRecManifest::try_load_pair(&dir).unwrap().unwrap();
        let mut raw_pack = fs::read(&pack_p2).unwrap();
        let last_idx = raw_pack.len() - 1;
        raw_pack[last_idx] ^= 0xFF;
        fs::write(&pack_p2, &raw_pack).unwrap();
        let mut sink_err = Vec::new();
        let any_err = loaded2
            .shard_channels
            .iter()
            .any(|ch| stream_channel_to_writer(&pack_p2, ch, &mut sink_err).is_err())
            || stream_channel_to_writer(&pack_p2, &loaded2.stats_channel, &mut sink_err).is_err();
        assert!(any_err, "corrupted pack payload must be detected");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn n1_missing_hit_span_and_n2_oversized_frame_len_rejected_without_panic_or_oom() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_rec_segpack_n1_n2_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let b_idx = shard_bucket_index("norm", 0).unwrap();
        let mut entry = ManifestLawEntry {
            law_id: "L000".into(),
            law_sha256_sig: vec![1],
            ctx_sig_bytes: vec![2],
            law_input_sig: "sig0".into(),
            knp_sig: LawKnpSig::default(),
            sem_sha256_hex: "bb".repeat(32),
            sem_rows: 1,
            sem_byte_len: 16,
            sem_stamp: SemFileStamp {
                byte_len: 16,
                mtime_sec: 10,
                mtime_nsec: 0,
                ctime_sec: 10,
                ctime_nsec: 0,
                dev: 1,
                ino: 1,
            },
            shard_presence_bitmap: [0; 4],
            has_typing_slice: false,
            has_penalty_slice: false,
        };
        entry.set_shard_present(b_idx);
        let plan = vec![LawMergeSource::Fresh(Box::new(FreshLawPackData {
            entry,
            shard_slices: vec![(b_idx, b"{\"law\":\"L000\"}\n".to_vec(), 1)],
            typing_bytes: Vec::new(),
            typing_rows: 0,
            penalty_bytes: Vec::new(),
            penalty_rows: 0,
            stats_blob: LawStatsBlob {
                st_json_bytes: b"{}".to_vec(),
                expired_counts: [0; 5],
                penalty_counter_pairs: vec![],
            },
        }))];

        commit_manifest_and_pack(CommitPackInputs {
            sem_dir: &dir,
            code_build_sig: "csig".into(),
            sem_version: "v1",
            rec_ver_sig: b"rv1".to_vec(),
            json_style: 0,
            np_enabled: false,
            knp_env_sig: "k0".into(),
            extra_ord_deleg_sig: String::new(),
            line_scan_cache: vec![],
            plan: &plan,
            old_state: None,
            allow_cow: false,
            opts: PackBuildOptions::default(),
            shards_out_dir: None,
            typing_sink: None,
            penalty_sink: None,
            cached_coverage_base_json: None,
            cached_penalty_stats_json: None,
            cached_junyong: None,
        })
        .unwrap();

        let (orig_m, pack_p) = SemRecManifest::try_load_pair(&dir).unwrap().unwrap();

        // N2-a: frame_len = u32::MAX (4GiB) 조작 시 vec![0u8; 4GiB] 할당 전에 즉시 Err 반환
        let mut huge_meta = orig_m.stats_channel.chunks[0].clone();
        huge_meta.frame_len = u32::MAX;
        assert!(read_and_verify_chunk(&pack_p, &huge_meta).is_err());

        // N2-b: frame_len 은 상한 이내이지만 pack_offset + frame_len > pack_file_len 인 경우 할당 전 즉시 Err 반환
        let mut overflow_file_meta = orig_m.stats_channel.chunks[0].clone();
        overflow_file_meta.frame_len = (orig_m.pack_file_len as u32) + 64;
        assert!(read_and_verify_chunk(&pack_p, &overflow_file_meta).is_err());
        let mut bad_m_n2 = orig_m.clone();
        bad_m_n2.stats_channel.chunks[0].frame_len = (orig_m.pack_file_len as u32) + 64;
        let enc_n2 = bad_m_n2.encode_compressed(1).unwrap();
        assert!(SemRecManifest::decode_compressed(&enc_n2).is_err());

        // N1-a: 샤드 채널에서 비어 있지 않은 법령 스팬이 누락된 매니페스트는 decode 및 병합 모두 Err 반환
        let mut bad_m_n1_shard = orig_m.clone();
        bad_m_n1_shard.shard_channels[b_idx].chunks[0].spans.clear();
        let enc_n1 = bad_m_n1_shard.encode_compressed(1).unwrap();
        assert!(SemRecManifest::decode_compressed(&enc_n1).is_err());

        let hit_plan = vec![LawMergeSource::Hit {
            old_order_idx: 0,
            updated_entry: orig_m.laws[0].clone(),
        }];
        let merge_err = commit_manifest_and_pack(CommitPackInputs {
            sem_dir: &dir,
            code_build_sig: "csig".into(),
            sem_version: "v1",
            rec_ver_sig: b"rv1".to_vec(),
            json_style: 0,
            np_enabled: false,
            knp_env_sig: "k0".into(),
            extra_ord_deleg_sig: String::new(),
            line_scan_cache: vec![],
            plan: &hit_plan,
            old_state: Some((&bad_m_n1_shard, &pack_p)),
            allow_cow: false,
            opts: PackBuildOptions::default(),
            shards_out_dir: None,
            typing_sink: None,
            penalty_sink: None,
            cached_coverage_base_json: None,
            cached_penalty_stats_json: None,
            cached_junyong: None,
        });
        assert!(
            merge_err.is_err(),
            "missing non-empty hit span must fail closed"
        );

        // N1-b: stats_channel 스팬 누락 시 load_hit_stats_blobs 가 패닉 없이 Err 반환
        let mut bad_stats_ch = orig_m.stats_channel.clone();
        bad_stats_ch.chunks[0].spans.clear();
        let wanted: std::collections::HashSet<u32> = [0u32].into_iter().collect();
        assert!(load_hit_stats_blobs(&pack_p, &bad_stats_ch, &wanted).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_segpack_canonical_sig_is_pickle_free_injective_and_rejects_v1_manifest() {
        use crate::recpkl::{ver_of, P};

        // 양성 1 (INV-10 / INV-06): 정규 서명은 Python pickle 헤더(0x80 0x04)를 쓰지 않고 `KSIG1` 로 시작하며,
        // Dict/Counter 열쇠 순서 및 ±0.0/NaN 표현에 무관하게 결정적 동일 바이트를 만든다.
        let rv = ver_of(r#"["sem-v3","rec-v1",false]"#).unwrap();
        let rv_sig = rv.to_canonical_sig_bytes();
        assert!(rv_sig.starts_with(b"KSIG1"));
        assert!(
            !rv_sig.starts_with(&[0x80, 0x04]),
            "must not emit Python pickle protocol header"
        );

        let dict_ab = P::Dict(vec![
            (P::Str("alpha".into()), P::Int(1)),
            (P::Str("beta".into()), P::Float(0.0)),
        ]);
        let dict_ba = P::Dict(vec![
            (P::Str("beta".into()), P::Float(-0.0)),
            (P::Str("alpha".into()), P::Int(1)),
        ]);
        assert_eq!(
            dict_ab.to_canonical_sig_bytes(),
            dict_ba.to_canonical_sig_bytes(),
            "Dict key order and signed zero must canonicalize identically"
        );
        assert_eq!(
            P::Float(f64::NAN).to_canonical_sig_bytes(),
            P::Float(f64::from_bits(0x7ff8_0000_0000_1234)).to_canonical_sig_bytes(),
            "NaN payloads must canonicalize identically"
        );

        // 음성 1 (INV-10 단사성): 서로 다른 타입·컨테이너·문자열 경계가 절대 같은 서명으로 충돌하지 않는다.
        let distinct_pairs: &[(P, P, &str)] = &[
            (
                P::List(vec![P::Int(1)]),
                P::Tuple(vec![P::Int(1)]),
                "List vs Tuple",
            ),
            (P::Int(1), P::UInt(1), "Int vs UInt"),
            (P::Int(1), P::Float(1.0), "Int vs Float"),
            (P::Int(1), P::Str("1".into()), "Int vs Str"),
            (P::None, P::Bool(false), "None vs Bool(false)"),
            (P::Bool(false), P::Int(0), "Bool(false) vs Int(0)"),
            (
                P::Dict(vec![(P::Str("k".into()), P::Int(1))]),
                P::Counter(vec![(P::Str("k".into()), P::Int(1))]),
                "Dict vs Counter",
            ),
            (
                P::Tuple(vec![P::Str("ab".into()), P::Str("c".into())]),
                P::Tuple(vec![P::Str("a".into()), P::Str("bc".into())]),
                "string concatenation boundary",
            ),
        ];
        for (lhs, rhs, label) in distinct_pairs {
            assert_ne!(
                lhs.to_canonical_sig_bytes(),
                rhs.to_canonical_sig_bytes(),
                "canonical signature collision on {label}"
            );
        }

        // 양성 2 + 음성 2 (INV-03 포맷 버전 회전): v2 매니페스트 왕복 성공 및 구 v1(pickle 기반) 헤더 즉시 거부.
        let dir = std::env::temp_dir().join(format!(
            "klaw_rec_segpack_v2_no_pickle_{}_{}",
            std::process::id(),
            NONCE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let b_idx = shard_bucket_index("norm", 0).unwrap();
        let fresh = FreshLawPackData {
            entry: ManifestLawEntry {
                law_id: "L000".into(),
                law_sha256_sig: P::Str("sha0".into()).to_canonical_sig_bytes(),
                ctx_sig_bytes: P::Tuple(vec![P::Str("fam".into()), P::Int(1)])
                    .to_canonical_sig_bytes(),
                law_input_sig: "sig0".into(),
                knp_sig: LawKnpSig::default(),
                sem_sha256_hex: "aa".repeat(32),
                sem_rows: 1,
                sem_byte_len: 18,
                sem_stamp: SemFileStamp {
                    byte_len: 18,
                    mtime_sec: 100,
                    mtime_nsec: 1,
                    ctime_sec: 100,
                    ctime_nsec: 1,
                    dev: 1,
                    ino: 1,
                },
                shard_presence_bitmap: [0; 4],
                has_typing_slice: false,
                has_penalty_slice: false,
            },
            shard_slices: vec![(b_idx, b"{\"law\":\"L000\"}\n".to_vec(), 1)],
            typing_bytes: Vec::new(),
            typing_rows: 0,
            penalty_bytes: Vec::new(),
            penalty_rows: 0,
            stats_blob: LawStatsBlob {
                st_json_bytes: b"{}".to_vec(),
                expired_counts: [0; 5],
                penalty_counter_pairs: vec![],
            },
        };
        let plan = vec![LawMergeSource::Fresh(Box::new(fresh))];
        let res = commit_manifest_and_pack(CommitPackInputs {
            sem_dir: &dir,
            code_build_sig: "csig".into(),
            sem_version: "v2",
            rec_ver_sig: rv_sig.clone(),
            json_style: 0,
            np_enabled: false,
            knp_env_sig: "k0".into(),
            extra_ord_deleg_sig: String::new(),
            line_scan_cache: vec![],
            plan: &plan,
            old_state: None,
            allow_cow: false,
            opts: PackBuildOptions::default(),
            shards_out_dir: None,
            typing_sink: None,
            penalty_sink: None,
            cached_coverage_base_json: None,
            cached_penalty_stats_json: None,
            cached_junyong: None,
        })
        .unwrap();
        assert_eq!(res.manifest.rec_ver_sig, rv_sig);

        let manifest_path = dir.join(SEM_REC_MANIFEST_FILE);
        let mut raw_manifest = fs::read(&manifest_path).unwrap();
        assert_eq!(
            u32::from_le_bytes(raw_manifest[8..12].try_into().unwrap()),
            3,
            "on-disk manifest must carry FORMAT_VERSION == 3"
        );
        assert!(SemRecManifest::decode_compressed(&raw_manifest).is_ok());
        // 양성 대조: v3 매니페스트+Pack 쌍은 쌍 단위 로드도 성공해야 아래 구버전 거부가 공허하지 않다.
        assert!(
            matches!(SemRecManifest::try_load_pair(&dir), Ok(Some(_))),
            "v3 manifest+pack pair must load before legacy downgrade"
        );

        // 음성 대조: 구 v2(record_id 없는 줄 캐시) 매니페스트도 버전 불일치로 거부되어
        // 정체성 없는 요약이 캐시에서 복원되지 않는다.
        let mut v2_manifest = raw_manifest.clone();
        v2_manifest[8..12].copy_from_slice(&2u32.to_le_bytes());
        let v2_err = SemRecManifest::decode_compressed(&v2_manifest)
            .expect_err("legacy v2 manifest must be rejected");
        assert!(
            v2_err.contains("version mismatch"),
            "unexpected error for v2 manifest: {v2_err}"
        );

        // 구 v1 헤더(1u32) 매니페스트는 과소 무효화 없이 즉시 거부되어 안전하게 Miss 재계산된다.
        raw_manifest[8..12].copy_from_slice(&1u32.to_le_bytes());
        let err = SemRecManifest::decode_compressed(&raw_manifest)
            .expect_err("legacy v1 pickle manifest must be rejected");
        assert!(
            err.contains("version mismatch"),
            "unexpected error for v1 manifest: {err}"
        );

        // 음성 3 (쌍 단위 회귀): 진짜 v1 매니페스트+Pack 쌍을 디스크에 둔 채 `try_load_pair` 가
        // 거부하고, 호출자(`klaw-sem`)의 경고 후 폐기 경로(`purge_corrupt_pack_pair`, 공유
        // 디렉터리 제외)가 쌍을 지우면 재조회는 전체 Miss(`Ok(None)`)로 떨어져 재구축된다.
        fs::write(&manifest_path, &raw_manifest).unwrap();
        let pack_path = dir.join(REC_BLOBS_PACK_FILE);
        let mut raw_pack = fs::read(&pack_path).unwrap();
        assert_eq!(
            u32::from_le_bytes(raw_pack[8..12].try_into().unwrap()),
            3,
            "on-disk pack must carry FORMAT_VERSION == 3 before v1 downgrade"
        );
        raw_pack[8..12].copy_from_slice(&1u32.to_le_bytes());
        fs::write(&pack_path, &raw_pack).unwrap();

        let pair_err = SemRecManifest::try_load_pair(&dir)
            .expect_err("legacy v1 manifest+pack pair must be rejected as a pair");
        assert!(
            pair_err.contains("version mismatch"),
            "unexpected error for v1 pair: {pair_err}"
        );

        purge_corrupt_pack_pair(&dir);
        assert!(
            !manifest_path.exists() && !pack_path.exists(),
            "caller discard path must remove both v1 pair files"
        );
        assert!(
            matches!(SemRecManifest::try_load_pair(&dir), Ok(None)),
            "after discarding the v1 pair, lookup must fall through to a full Miss"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
