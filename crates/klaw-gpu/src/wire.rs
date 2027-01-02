//! 트랙 간 고정 이진 프레임 규약 (`KEB1` / `KEB2` / `KER1`, `#456` 4.2절: `GPU-B` ↔ `GPU-E` ↔ `GPU-F`).
//!
//! - `BatchEarleyReq`: 리틀 엔디안 헤더(`magic = *b"KEB1"`, `bucket_max_len: 16|32|63`,
//!   `start_sym: u8`, `count: u32`, `grammar_sha256: [u8; 32]`) + 문장별 길이 `u8` + 어절별 품사 마스크 `u64` + 전체 SHA-256.
//! - `EarleyJobPayload`(`KEB2`): 원격 워커 작업 페이로드. `magic = *b"KEB2"` + `grammar_len: u32` + 문법 본문(`KGR1`)
//!   + `KEB1` 요청 + 전체 SHA-256. 워커는 문법 본문을 복원해 `KEB1` 헤더의 `grammar_sha256`과 대조한 뒤 실행한다.
//!   기존 `KEB1` 페이로드는 형식 호환으로 읽되 문법 본문이 없으므로 명시 실패한다 (#899).
//! - `BatchEarleyResp`: 리틀 엔디안 헤더(`magic = *b"KER1"`, `count: u32`) + 문장별 파싱 성공 플래그(`u8`),
//!   `best_prefix: u8`, 정규 순서 `Dag`(`sym_nodes`, `item_nodes`) + 전체 SHA-256.

use ksem_earley::{Child, Dag, Grammar, Limits, Rule};
use sha2::{Digest, Sha256};

pub const KEB1_MAGIC: [u8; 4] = *b"KEB1";
pub const KEB2_MAGIC: [u8; 4] = *b"KEB2";
pub const KGR1_MAGIC: [u8; 4] = *b"KGR1";
pub const KER1_MAGIC: [u8; 4] = *b"KER1";
pub const KER2_MAGIC: [u8; 4] = *b"KER2";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BucketLen {
    B16 = 16,
    B32 = 32,
    B63 = 63,
}

impl BucketLen {
    /// 길이 버킷 정책 (`6..=16` -> 16, `17..=32` -> 32, `33..=63` -> 63; `n <= 5` 및 `n > 63` 은 CPU 패스트패스 `None`).
    pub fn for_len(n: usize) -> Option<Self> {
        match n {
            6..=16 => Some(Self::B16),
            17..=32 => Some(Self::B32),
            33..=63 => Some(Self::B63),
            _ => None,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            16 => Some(Self::B16),
            32 => Some(Self::B32),
            63 => Some(Self::B63),
            _ => None,
        }
    }

    pub fn max_len(self) -> usize {
        self as u8 as usize
    }

    pub fn cells_per_sentence(self) -> usize {
        let m = self.max_len();
        ((m + 1) * (m + 2)) / 2
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    TooShort,
    BadMagic,
    BadBucket(u8),
    ChecksumMismatch,
    SentenceExceedsBucket { len: u8, bucket: u8 },
    TruncatedPayload,
    TrailingBytes,
    InvalidFlag(u8),
    BadGrammar(String),
}

/// `gpu_earley_batch` 작업 페이로드 해석 오류 (#899).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EarleyPayloadError {
    /// 와이어 프레임 자체가 손상되었거나 규격을 벗어남.
    Wire(WireError),
    /// 기존 `KEB1` 페이로드에는 문법 본문이 없어 실행할 수 없음.
    MissingGrammar,
    /// 페이로드의 문법 해시가 `KEB1` 헤더의 `grammar_sha256`과 다름.
    GrammarHashMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
}

impl From<WireError> for EarleyPayloadError {
    fn from(e: WireError) -> Self {
        Self::Wire(e)
    }
}

fn hex32(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

impl std::fmt::Display for EarleyPayloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Wire(e) => write!(f, "와이어 프레임 오류: {e:?}"),
            Self::MissingGrammar => {
                write!(f, "페이로드에 문법 본문이 없음(레거시 KEB1) — 문법을 포함한 KEB2 페이로드가 필요함")
            }
            Self::GrammarHashMismatch { expected, actual } => write!(
                f,
                "문법 해시 불일치: 요청 {}, 본문 {}",
                hex32(expected),
                hex32(actual)
            ),
        }
    }
}

impl std::error::Error for EarleyPayloadError {}

/// `Grammar`의 결정적 이진 직렬화(`KGR1`). 원격 페이로드에 문법 본문을 싣기 위해 쓴다 (#899).
///
/// 레이아웃(리틀 엔디안): `magic = *b"KGR1"`, `num_syms: u32`, `nonterm: u64`, `nullable: u64`,
/// `elems_sym: i32`, `args_sym: i32`(`-1` = 없음), `limits.max_rules/max_rhs/max_len: u32`,
/// `rule_count: u32`, 규칙마다 `lhs: u32`, `req: u64`, `rhs_len: u32`, `rhs: u32 × rhs_len`.
/// `grammar_sha256`과 마찬가지로 필드 순서가 고정이라 같은 문법은 늘 같은 바이트열이 된다.
pub fn encode_grammar(g: &Grammar) -> Vec<u8> {
    let mut buf = Vec::with_capacity(48 + g.rules.len() * 24);
    buf.extend_from_slice(&KGR1_MAGIC);
    buf.extend_from_slice(&(g.num_syms as u32).to_le_bytes());
    buf.extend_from_slice(&g.nonterm.to_le_bytes());
    buf.extend_from_slice(&g.nullable.to_le_bytes());
    let opt_sym = |v: Option<usize>| -> i32 { v.map_or(-1, |x| x as i32) };
    buf.extend_from_slice(&opt_sym(g.elems_sym).to_le_bytes());
    buf.extend_from_slice(&opt_sym(g.args_sym).to_le_bytes());
    buf.extend_from_slice(&(g.limits.max_rules as u32).to_le_bytes());
    buf.extend_from_slice(&(g.limits.max_rhs as u32).to_le_bytes());
    buf.extend_from_slice(&(g.limits.max_len as u32).to_le_bytes());
    buf.extend_from_slice(&(g.rules.len() as u32).to_le_bytes());
    for r in &g.rules {
        buf.extend_from_slice(&(r.lhs as u32).to_le_bytes());
        buf.extend_from_slice(&r.req.to_le_bytes());
        buf.extend_from_slice(&(r.rhs.len() as u32).to_le_bytes());
        for &s in &r.rhs {
            buf.extend_from_slice(&(s as u32).to_le_bytes());
        }
    }
    buf
}

/// `KGR1` 문법 본문을 읽어 `Grammar`를 재구성한다. `Grammar::new`의 모든 불변식을 검사한다.
pub fn decode_grammar(bytes: &[u8]) -> Result<Grammar, WireError> {
    if bytes.len() < 48 {
        return Err(WireError::TooShort);
    }
    if bytes[0..4] != KGR1_MAGIC {
        return Err(WireError::BadMagic);
    }
    let mut pos = 4usize;
    let num_syms = read_u32(bytes, &mut pos)? as usize;
    let nonterm = read_u64(bytes, &mut pos)?;
    let nullable = read_u64(bytes, &mut pos)?;
    let parse_opt_sym = |raw: i32| -> Result<Option<usize>, WireError> {
        if raw == -1 {
            Ok(None)
        } else if raw >= 0 {
            Ok(Some(raw as usize))
        } else {
            Err(WireError::BadGrammar(format!(
                "특수 기호 번호가 -1보다 작음: {raw}"
            )))
        }
    };
    let elems_sym = parse_opt_sym(read_i32(bytes, &mut pos)?)?;
    let args_sym = parse_opt_sym(read_i32(bytes, &mut pos)?)?;
    let max_rules = read_u32(bytes, &mut pos)? as usize;
    let max_rhs = read_u32(bytes, &mut pos)? as usize;
    let max_len = read_u32(bytes, &mut pos)? as usize;
    let rule_count = read_u32(bytes, &mut pos)? as usize;
    if max_rules == 0 || max_rhs == 0 || max_len == 0 {
        return Err(WireError::BadGrammar("limits 값이 0".into()));
    }
    let mut rules = Vec::with_capacity(rule_count.min((bytes.len() - pos) / 20 + 1));
    for _ in 0..rule_count {
        let lhs = read_u32(bytes, &mut pos)? as usize;
        let req = read_u64(bytes, &mut pos)?;
        let rhs_len = read_u32(bytes, &mut pos)? as usize;
        let mut rhs = Vec::with_capacity(rhs_len.min((bytes.len() - pos) / 4 + 1));
        for _ in 0..rhs_len {
            rhs.push(read_u32(bytes, &mut pos)? as usize);
        }
        rules.push(Rule { lhs, rhs, req });
    }
    if pos != bytes.len() {
        return Err(WireError::TrailingBytes);
    }
    let limits = Limits {
        max_rules,
        max_rhs,
        max_len,
    };
    Grammar::new(
        num_syms, nonterm, nullable, rules, elems_sym, args_sym, limits,
    )
    .map_err(|e| WireError::BadGrammar(format!("{e:?}")))
}

/// 문법 표의 결정적 SHA-256 해시.
pub fn grammar_sha256(g: &Grammar) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update((g.num_syms as u32).to_le_bytes());
    h.update(g.nonterm.to_le_bytes());
    h.update(g.nullable.to_le_bytes());
    h.update((g.elems_sym.map(|x| x as u32).unwrap_or(u32::MAX)).to_le_bytes());
    h.update((g.args_sym.map(|x| x as u32).unwrap_or(u32::MAX)).to_le_bytes());
    h.update((g.rules.len() as u32).to_le_bytes());
    for r in &g.rules {
        h.update((r.lhs as u32).to_le_bytes());
        h.update((r.rhs.len() as u32).to_le_bytes());
        for &s in &r.rhs {
            h.update((s as u32).to_le_bytes());
        }
        h.update(r.req.to_le_bytes());
    }
    h.finalize().into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchEarleyReq {
    pub bucket_max_len: u8,
    pub start_sym: u8,
    pub grammar_sha256: [u8; 32],
    pub sentences: Vec<Vec<u64>>,
}

impl BatchEarleyReq {
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let Some(bucket) = BucketLen::from_u8(self.bucket_max_len) else {
            return Err(WireError::BadBucket(self.bucket_max_len));
        };
        let bmax = bucket.max_len();
        let mut buf = Vec::with_capacity(74 + self.sentences.len() * 128);
        buf.extend_from_slice(&KEB1_MAGIC);
        buf.push(self.bucket_max_len);
        buf.push(self.start_sym);
        buf.extend_from_slice(&(self.sentences.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.grammar_sha256);
        for s in &self.sentences {
            if s.len() > bmax {
                return Err(WireError::SentenceExceedsBucket {
                    len: s.len().min(255) as u8,
                    bucket: self.bucket_max_len,
                });
            }
            buf.push(s.len() as u8);
            for &m in s {
                buf.extend_from_slice(&m.to_le_bytes());
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        Ok(buf)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < 42 + 32 {
            return Err(WireError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(WireError::ChecksumMismatch);
        }
        if body[0..4] != KEB1_MAGIC {
            return Err(WireError::BadMagic);
        }
        let bucket_max_len = body[4];
        let Some(bucket) = BucketLen::from_u8(bucket_max_len) else {
            return Err(WireError::BadBucket(bucket_max_len));
        };
        let bmax = bucket.max_len();
        let start_sym = body[5];
        let count = u32::from_le_bytes([body[6], body[7], body[8], body[9]]) as usize;
        let mut grammar_sha256 = [0u8; 32];
        grammar_sha256.copy_from_slice(&body[10..42]);

        let mut pos = 42usize;
        let mut sentences = Vec::with_capacity(count.min((body.len() - 42) + 1));
        for _ in 0..count {
            if pos >= body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let len = body[pos] as usize;
            pos += 1;
            if len > bmax {
                return Err(WireError::SentenceExceedsBucket {
                    len: len as u8,
                    bucket: bucket_max_len,
                });
            }
            let need = len * 8;
            if pos + need > body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let mut masks = Vec::with_capacity(len);
            for _ in 0..len {
                let mut b = [0u8; 8];
                b.copy_from_slice(&body[pos..pos + 8]);
                masks.push(u64::from_le_bytes(b));
                pos += 8;
            }
            sentences.push(masks);
        }
        if pos != body.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self {
            bucket_max_len,
            start_sym,
            grammar_sha256,
            sentences,
        })
    }
}

/// `gpu_earley_batch` 작업 페이로드(`KEB2`): 문법 본문(`KGR1`) + `KEB1` 요청.
#[derive(Clone, Debug)]
pub struct EarleyJobPayload {
    pub grammar: Grammar,
    pub request: BatchEarleyReq,
}

impl EarleyJobPayload {
    /// `KEB2` 프레임으로 직렬화한다.
    /// 레이아웃: `magic = *b"KEB2"`, `grammar_len: u32`, 문법 본문(`KGR1`), `KEB1` 요청,
    /// 전체 SHA-256. `KEB1` 요청 헤더의 `grammar_sha256`은 문법 본문의 `grammar_sha256(&grammar)`과
    /// 같아야 하며, 이 검증은 `decode_earley_job_payload`에서 한다.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let grammar_bytes = encode_grammar(&self.grammar);
        let req_bytes = self.request.encode()?;
        let mut buf = Vec::with_capacity(8 + grammar_bytes.len() + req_bytes.len() + 32);
        buf.extend_from_slice(&KEB2_MAGIC);
        buf.extend_from_slice(&(grammar_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(&grammar_bytes);
        buf.extend_from_slice(&req_bytes);
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        Ok(buf)
    }
}

/// `gpu_earley_batch` 작업 페이로드를 해석한다 (#899).
///
/// - `KEB2`: 문법 본문을 복원하고 `KEB1` 헤더의 `grammar_sha256`과 대조한 뒤 반환한다.
/// - `KEB1`: 기존 페이로드 형식은 그대로 읽히지만 문법 본문이 없어 실행할 수 없으므로
///   `EarleyPayloadError::MissingGrammar`로 명시 실패한다.
pub fn decode_earley_job_payload(bytes: &[u8]) -> Result<EarleyJobPayload, EarleyPayloadError> {
    if bytes.len() >= 4 && bytes[0..4] == KEB2_MAGIC {
        if bytes.len() < 8 + 32 {
            return Err(WireError::TooShort.into());
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let digest: [u8; 32] = Sha256::digest(body).into();
        if digest != tail {
            return Err(WireError::ChecksumMismatch.into());
        }
        let g_len = u32::from_le_bytes([body[4], body[5], body[6], body[7]]) as usize;
        if g_len == 0 {
            return Err(WireError::BadGrammar("문법 본문이 비어 있음".into()).into());
        }
        let g_end = 8usize
            .checked_add(g_len)
            .filter(|&end| end <= body.len())
            .ok_or(WireError::TruncatedPayload)?;
        let grammar = decode_grammar(&body[8..g_end])?;
        let request = BatchEarleyReq::decode(&body[g_end..])?;
        let actual = grammar_sha256(&grammar);
        if actual != request.grammar_sha256 {
            return Err(EarleyPayloadError::GrammarHashMismatch {
                expected: request.grammar_sha256,
                actual,
            });
        }
        Ok(EarleyJobPayload { grammar, request })
    } else if bytes.len() >= 4 && bytes[0..4] == KEB1_MAGIC {
        // 기존 KEB1은 프레임 자체는 유효하게 디코딩되지만 문법 본문이 없어 실행할 수 없다.
        BatchEarleyReq::decode(bytes)?;
        Err(EarleyPayloadError::MissingGrammar)
    } else if bytes.len() < 4 {
        Err(WireError::TooShort.into())
    } else {
        Err(WireError::BadMagic.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarleyItemResp {
    pub parsed: bool,
    pub best_prefix: u8,
    pub dag: Dag,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchEarleyResp {
    pub items: Vec<EarleyItemResp>,
}

const NONE_U32: u32 = u32::MAX;

impl BatchEarleyResp {
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(40 + self.items.len() * 64);
        buf.extend_from_slice(&KER1_MAGIC);
        buf.extend_from_slice(&(self.items.len() as u32).to_le_bytes());
        for it in &self.items {
            buf.push(u8::from(it.parsed));
            buf.push(it.best_prefix);
            if !it.parsed {
                continue;
            }
            buf.extend_from_slice(&(it.dag.sym_nodes.len() as u32).to_le_bytes());
            for sn in &it.dag.sym_nodes {
                buf.extend_from_slice(&(sn.len() as u32).to_le_bytes());
                for &(ri, iid) in sn {
                    buf.extend_from_slice(&(ri as u32).to_le_bytes());
                    buf.extend_from_slice(&iid.map(|x| x as u32).unwrap_or(NONE_U32).to_le_bytes());
                }
            }
            buf.extend_from_slice(&(it.dag.item_nodes.len() as u32).to_le_bytes());
            for in_node in &it.dag.item_nodes {
                buf.extend_from_slice(&(in_node.len() as u32).to_le_bytes());
                for &(prev, child) in in_node {
                    buf.extend_from_slice(
                        &prev.map(|x| x as u32).unwrap_or(NONE_U32).to_le_bytes(),
                    );
                    match child {
                        Child::Term { m, stem } => {
                            buf.push(0u8);
                            buf.extend_from_slice(&(m as u32).to_le_bytes());
                            buf.extend_from_slice(&(stem as u32).to_le_bytes());
                        }
                        Child::Sym(sid) => {
                            buf.push(1u8);
                            buf.extend_from_slice(&(sid as u32).to_le_bytes());
                        }
                    }
                }
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        buf
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < 8 + 32 {
            return Err(WireError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(WireError::ChecksumMismatch);
        }
        if body[0..4] != KER1_MAGIC {
            return Err(WireError::BadMagic);
        }
        let count = read_u32(body, &mut 4)? as usize;
        let mut pos = 8usize;
        let mut items = Vec::with_capacity(count.min((body.len() - 8) / 2 + 1));
        for _ in 0..count {
            let parsed_b = read_u8(body, &mut pos)?;
            let parsed = match parsed_b {
                0 => false,
                1 => true,
                v => return Err(WireError::InvalidFlag(v)),
            };
            let best_prefix = read_u8(body, &mut pos)?;
            if !parsed {
                items.push(EarleyItemResp {
                    parsed: false,
                    best_prefix,
                    dag: Dag::default(),
                });
                continue;
            }
            let n_sym = read_u32(body, &mut pos)? as usize;
            let mut sym_nodes = Vec::with_capacity(n_sym.min(body.len() - pos + 1));
            for _ in 0..n_sym {
                let deg = read_u32(body, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((body.len() - pos) / 8 + 1));
                for _ in 0..deg {
                    let ri = read_u32(body, &mut pos)? as usize;
                    let iid_raw = read_u32(body, &mut pos)?;
                    let iid = if iid_raw == NONE_U32 {
                        None
                    } else {
                        Some(iid_raw as usize)
                    };
                    edges.push((ri, iid));
                }
                sym_nodes.push(edges);
            }
            let n_item = read_u32(body, &mut pos)? as usize;
            let mut item_nodes = Vec::with_capacity(n_item.min(body.len() - pos + 1));
            for _ in 0..n_item {
                let deg = read_u32(body, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((body.len() - pos) / 9 + 1));
                for _ in 0..deg {
                    let prev_raw = read_u32(body, &mut pos)?;
                    let prev = if prev_raw == NONE_U32 {
                        None
                    } else {
                        Some(prev_raw as usize)
                    };
                    let kind = read_u8(body, &mut pos)?;
                    let child = match kind {
                        0 => {
                            let m = read_u32(body, &mut pos)? as usize;
                            let stem = read_u32(body, &mut pos)? as usize;
                            Child::Term { m, stem }
                        }
                        1 => {
                            let sid = read_u32(body, &mut pos)? as usize;
                            Child::Sym(sid)
                        }
                        v => return Err(WireError::InvalidFlag(v)),
                    };
                    edges.push((prev, child));
                }
                item_nodes.push(edges);
            }
            items.push(EarleyItemResp {
                parsed: true,
                best_prefix,
                dag: Dag {
                    sym_nodes,
                    item_nodes,
                },
            });
        }
        if pos != body.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self { items })
    }
}

fn read_u8(body: &[u8], pos: &mut usize) -> Result<u8, WireError> {
    if *pos >= body.len() {
        return Err(WireError::TruncatedPayload);
    }
    let v = body[*pos];
    *pos += 1;
    Ok(v)
}

fn read_u32(body: &[u8], pos: &mut usize) -> Result<u32, WireError> {
    if *pos + 4 > body.len() {
        return Err(WireError::TruncatedPayload);
    }
    let v = u32::from_le_bytes([body[*pos], body[*pos + 1], body[*pos + 2], body[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

fn read_u64(body: &[u8], pos: &mut usize) -> Result<u64, WireError> {
    if *pos + 8 > body.len() {
        return Err(WireError::TruncatedPayload);
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(&body[*pos..*pos + 8]);
    *pos += 8;
    Ok(u64::from_le_bytes(b))
}

fn read_i32(body: &[u8], pos: &mut usize) -> Result<i32, WireError> {
    read_u32(body, pos).map(|v| v as i32)
}

#[inline]
fn write_var_u32(buf: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        buf.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

#[inline]
fn read_var_u32(body: &[u8], pos: &mut usize) -> Result<u32, WireError> {
    let mut val = 0u32;
    let mut shift = 0u32;
    loop {
        if *pos >= body.len() {
            return Err(WireError::TruncatedPayload);
        }
        let b = body[*pos];
        *pos += 1;
        if shift >= 28 && (b >> 4) != 0 {
            return Err(WireError::InvalidFlag(b));
        }
        val |= ((b & 0x7F) as u32) << shift;
        if b < 0x80 {
            return Ok(val);
        }
        shift += 7;
    }
}

impl BatchEarleyResp {
    /// LEB128 varint 압축 `KER2` 프레임 인코딩 (로컬/SSH 파이프 전송량 4~6배 절감).
    pub fn encode_compact(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(16 + self.items.len() * 16);
        buf.extend_from_slice(&KER2_MAGIC);
        write_var_u32(&mut buf, self.items.len() as u32);
        for it in &self.items {
            buf.push(u8::from(it.parsed));
            buf.push(it.best_prefix);
            if !it.parsed {
                continue;
            }
            write_var_u32(&mut buf, it.dag.sym_nodes.len() as u32);
            for sn in &it.dag.sym_nodes {
                write_var_u32(&mut buf, sn.len() as u32);
                for &(ri, iid) in sn {
                    write_var_u32(&mut buf, ri as u32);
                    write_var_u32(&mut buf, iid.map(|x| x as u32 + 1).unwrap_or(0));
                }
            }
            write_var_u32(&mut buf, it.dag.item_nodes.len() as u32);
            for in_node in &it.dag.item_nodes {
                write_var_u32(&mut buf, in_node.len() as u32);
                for &(prev, child) in in_node {
                    write_var_u32(&mut buf, prev.map(|x| x as u32 + 1).unwrap_or(0));
                    match child {
                        Child::Term { m, stem } => {
                            write_var_u32(&mut buf, (m as u32) << 1);
                            write_var_u32(&mut buf, stem as u32);
                        }
                        Child::Sym(sid) => {
                            write_var_u32(&mut buf, ((sid as u32) << 1) | 1);
                        }
                    }
                }
            }
        }
        buf
    }

    /// `KER2` varint 압축 프레임 디코딩.
    pub fn decode_compact(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < 5 {
            return Err(WireError::TooShort);
        }
        if bytes[0..4] != KER2_MAGIC {
            return Err(WireError::BadMagic);
        }
        let mut pos = 4usize;
        let count = read_var_u32(bytes, &mut pos)? as usize;
        let mut items = Vec::with_capacity(count.min((bytes.len() - pos) / 2 + 1));
        for _ in 0..count {
            let parsed_b = read_u8(bytes, &mut pos)?;
            let parsed = match parsed_b {
                0 => false,
                1 => true,
                v => return Err(WireError::InvalidFlag(v)),
            };
            let best_prefix = read_u8(bytes, &mut pos)?;
            if !parsed {
                items.push(EarleyItemResp {
                    parsed: false,
                    best_prefix,
                    dag: Dag::default(),
                });
                continue;
            }
            let n_sym = read_var_u32(bytes, &mut pos)? as usize;
            let mut sym_nodes = Vec::with_capacity(n_sym.min(bytes.len() - pos + 1));
            for _ in 0..n_sym {
                let deg = read_var_u32(bytes, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((bytes.len() - pos) / 2 + 1));
                for _ in 0..deg {
                    let ri = read_var_u32(bytes, &mut pos)? as usize;
                    let iid_p1 = read_var_u32(bytes, &mut pos)?;
                    let iid = if iid_p1 == 0 {
                        None
                    } else {
                        Some((iid_p1 - 1) as usize)
                    };
                    edges.push((ri, iid));
                }
                sym_nodes.push(edges);
            }
            let n_item = read_var_u32(bytes, &mut pos)? as usize;
            let mut item_nodes = Vec::with_capacity(n_item.min(bytes.len() - pos + 1));
            for _ in 0..n_item {
                let deg = read_var_u32(bytes, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((bytes.len() - pos) / 2 + 1));
                for _ in 0..deg {
                    let prev_p1 = read_var_u32(bytes, &mut pos)?;
                    let prev = if prev_p1 == 0 {
                        None
                    } else {
                        Some((prev_p1 - 1) as usize)
                    };
                    let tag_val = read_var_u32(bytes, &mut pos)?;
                    let child = if (tag_val & 1) == 0 {
                        let m = (tag_val >> 1) as usize;
                        let stem = read_var_u32(bytes, &mut pos)? as usize;
                        Child::Term { m, stem }
                    } else {
                        Child::Sym((tag_val >> 1) as usize)
                    };
                    edges.push((prev, child));
                }
                item_nodes.push(edges);
            }
            items.push(EarleyItemResp {
                parsed: true,
                best_prefix,
                dag: Dag {
                    sym_nodes,
                    item_nodes,
                },
            });
        }
        if pos != bytes.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self { items })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ker2_compact_roundtrip_matches_ker1() {
        let resp = BatchEarleyResp {
            items: vec![
                EarleyItemResp {
                    parsed: true,
                    best_prefix: 7,
                    dag: Dag {
                        sym_nodes: vec![vec![(12, Some(0)), (45, None)], vec![(170, Some(2))]],
                        item_nodes: vec![
                            vec![
                                (None, Child::Term { m: 3, stem: 19 }),
                                (Some(0), Child::Sym(1)),
                            ],
                            vec![
                                (Some(1), Child::Term { m: 62, stem: 18 }),
                                (None, Child::Sym(200)),
                            ],
                        ],
                    },
                },
                EarleyItemResp {
                    parsed: false,
                    best_prefix: 2,
                    dag: Dag::default(),
                },
            ],
        };
        let c = resp.encode_compact();
        let k1 = resp.encode();
        assert!(c.len() < k1.len());
        let decoded = BatchEarleyResp::decode_compact(&c).unwrap();
        assert_eq!(decoded, resp);
    }

    /// S -> A | T, A -> T 인 작은 문법. 기호 0,1 = 비단말, 2 = 단말.
    fn sample_grammar() -> Grammar {
        let rules = vec![
            Rule {
                lhs: 0,
                rhs: vec![1],
                req: 0,
            },
            Rule {
                lhs: 0,
                rhs: vec![2],
                req: 1 << 2,
            },
            Rule {
                lhs: 1,
                rhs: vec![2],
                req: 1 << 2,
            },
        ];
        Grammar::new(3, 0b011, 0, rules, Some(0), Some(1), Limits::default()).expect("샘플 문법")
    }

    fn sample_req(g: &Grammar) -> BatchEarleyReq {
        BatchEarleyReq {
            bucket_max_len: 16,
            start_sym: 0,
            grammar_sha256: grammar_sha256(g),
            sentences: vec![vec![1 << 2; 16], vec![(1 << 2), (1 << 2), 1 << 0]],
        }
    }

    #[test]
    fn grammar_body_roundtrip_and_bad_frames() {
        let g = sample_grammar();
        let bytes = encode_grammar(&g);
        assert_eq!(&bytes[0..4], b"KGR1");
        let decoded = decode_grammar(&bytes).expect("KGR1 decode");
        assert_eq!(grammar_sha256(&decoded), grammar_sha256(&g));
        assert_eq!(encode_grammar(&decoded), bytes);
        assert_eq!(decoded.elems_sym, Some(0));
        assert_eq!(decoded.args_sym, Some(1));
        assert_eq!(decoded.limits.max_rules, Limits::default().max_rules);

        // 잘린 본문·잘못된 magic·덧붙은 바이트는 거부한다.
        assert!(decode_grammar(&bytes[..bytes.len() - 1]).is_err());
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_grammar(&bad_magic).err(), Some(WireError::BadMagic));
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(decode_grammar(&extra).err(), Some(WireError::TrailingBytes));
    }

    #[test]
    fn keb2_roundtrip_missing_grammar_and_hash_mismatch() {
        let g = sample_grammar();
        let req = sample_req(&g);
        let payload = EarleyJobPayload {
            grammar: g.clone(),
            request: req.clone(),
        };
        let bytes = payload.encode().expect("KEB2 encode");
        assert_eq!(&bytes[0..4], b"KEB2");

        let decoded = decode_earley_job_payload(&bytes).expect("KEB2 decode");
        assert_eq!(decoded.request, req);
        assert_eq!(grammar_sha256(&decoded.grammar), grammar_sha256(&g));

        // 문법 본문 1바이트 변조는 전체 SHA-256 검증에서 차단된다.
        let mut tampered = bytes.clone();
        tampered[8 + 10] ^= 0x01;
        assert_eq!(
            decode_earley_job_payload(&tampered).err(),
            Some(EarleyPayloadError::Wire(WireError::ChecksumMismatch))
        );

        // 기존 KEB1은 프레임은 유효하지만 문법 본문이 없어 명시 실패한다.
        let legacy = req.encode().expect("KEB1 encode");
        assert_eq!(&legacy[0..4], b"KEB1");
        assert_eq!(
            decode_earley_job_payload(&legacy).err(),
            Some(EarleyPayloadError::MissingGrammar)
        );
        // 손상된 KEB1은 MissingGrammar가 아니라 와이어 오류로 보고한다.
        let mut broken_legacy = legacy.clone();
        broken_legacy[12] ^= 0x01;
        assert!(matches!(
            decode_earley_job_payload(&broken_legacy),
            Err(EarleyPayloadError::Wire(WireError::ChecksumMismatch))
        ));

        // 헤더 해시와 문법 본문 해시가 다르면 GrammarHashMismatch.
        let mut wrong = req.clone();
        wrong.grammar_sha256[0] ^= 0xff;
        let wrong_hash = wrong.grammar_sha256;
        let wrong_bytes = EarleyJobPayload {
            grammar: g.clone(),
            request: wrong,
        }
        .encode()
        .unwrap();
        match decode_earley_job_payload(&wrong_bytes) {
            Err(EarleyPayloadError::GrammarHashMismatch { expected, actual }) => {
                assert_eq!(actual, grammar_sha256(&g));
                assert_eq!(expected, wrong_hash);
            }
            other => panic!("GrammarHashMismatch를 기대했으나 {other:?}"),
        }
    }

    #[test]
    fn unknown_magic_is_explicit_error() {
        assert_eq!(
            decode_earley_job_payload(b"XXXX1234567890").err(),
            Some(EarleyPayloadError::Wire(WireError::BadMagic))
        );
        assert_eq!(
            decode_earley_job_payload(b"XX").err(),
            Some(EarleyPayloadError::Wire(WireError::TooShort))
        );
    }
}
