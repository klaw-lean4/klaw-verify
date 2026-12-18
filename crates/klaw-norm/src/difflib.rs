//! difflib.SequenceMatcher(None, a, b) (autojunk=True) 의 real_quick_ratio·quick_ratio·ratio 포팅. 글자(코드포인트) 단위.
use std::collections::HashMap;

pub struct Sm<'a> {
    a: &'a [char],
    b: &'a [char],
    b2j: Option<HashMap<char, Vec<usize>>>,
}

fn calc(matches: usize, length: usize) -> f64 {
    if length > 0 {
        2.0 * matches as f64 / length as f64
    } else {
        1.0
    }
}

impl<'a> Sm<'a> {
    pub fn new(a: &'a [char], b: &'a [char]) -> Self {
        Sm { a, b, b2j: None }
    }

    pub fn real_quick_ratio(&self) -> f64 {
        let (la, lb) = (self.a.len(), self.b.len());
        calc(la.min(lb), la + lb)
    }

    pub fn quick_ratio(&self) -> f64 {
        let mut full: HashMap<char, i64> = HashMap::new();
        for &c in self.b {
            *full.entry(c).or_insert(0) += 1;
        }
        let mut avail: HashMap<char, i64> = HashMap::new();
        let mut matches = 0;
        for &c in self.a {
            let n = match avail.get(&c) {
                Some(&n) => n,
                None => *full.get(&c).unwrap_or(&0),
            };
            avail.insert(c, n - 1);
            if n > 0 {
                matches += 1;
            }
        }
        calc(matches, self.a.len() + self.b.len())
    }

    fn chain_b(&mut self) {
        let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
        for (i, &c) in self.b.iter().enumerate() {
            b2j.entry(c).or_default().push(i);
        }
        let n = self.b.len();
        if n >= 200 {
            let ntest = n / 100 + 1;
            b2j.retain(|_, v| v.len() <= ntest);
        }
        self.b2j = Some(b2j);
    }

    fn find_longest_match(
        &self,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let (a, b) = (self.a, self.b);
        let b2j = self.b2j.as_ref().unwrap();
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut newj2len: HashMap<usize, usize> = HashMap::new();
            if let Some(js) = b2j.get(&a[i]) {
                for &j in js {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = (if j > 0 {
                        j2len.get(&(j - 1)).copied().unwrap_or(0)
                    } else {
                        0
                    }) + 1;
                    newj2len.insert(j, k);
                    if k > bestsize {
                        besti = i + 1 - k;
                        bestj = j + 1 - k;
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        // 쓰레기(junk) 판정이 없으므로(isjunk=None) 인기 글자도 junk 가 아니다: 양옆으로 같은 글자를 늘린다
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi
            && bestj + bestsize < bhi
            && a[besti + bestsize] == b[bestj + bestsize]
        {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    pub fn ratio(&mut self) -> f64 {
        if self.b2j.is_none() {
            self.chain_b();
        }
        let (la, lb) = (self.a.len(), self.b.len());
        let mut queue = vec![(0, la, 0, lb)];
        let mut matches = 0;
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.find_longest_match(alo, ahi, blo, bhi);
            if k > 0 {
                matches += k;
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + k < ahi && j + k < bhi {
                    queue.push((i + k, ahi, j + k, bhi));
                }
            }
        }
        calc(matches, la + lb)
    }
}
