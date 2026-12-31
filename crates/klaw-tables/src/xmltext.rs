//! quick-xml 0.42 텍스트 이벤트 복원 도우미.
//!
//! quick-xml 0.42 는 텍스트 안의 엔티티·문자 참조(`&lt;`, `&amp;`, `&#49;` …)를
//! `Event::Text` 에 담지 않고 별도 `Event::GeneralRef` 로 분리해 낸다
//! (`BytesText::unescape`/`decode` 제거, `BytesText` 는 `Cow<str>` 저장).
//! 0.37 의 `BytesText::unescape()` 와 같은 단위(마크업 사이 한 텍스트 덩어리)로
//! 처리하기 위해 연속된 `Text`/`GeneralRef` 이벤트의 원문을 이어 붙이고, 마크업
//! 경계에서 [`quick_xml::escape::unescape`] 로 한 번에 해석한다.

use quick_xml::events::Event;

/// 마크업 사이 텍스트 덩어리(원문 이스케이프 상태) 누적기.
#[derive(Default)]
pub(crate) struct TextRun {
    raw: String,
}

impl TextRun {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// `Text`/`GeneralRef` 이벤트면 원문 조각을 누적하고 `true` 를 돌려준다.
    /// 그 밖의 이벤트(마크업 경계)면 아무것도 하지 않고 `false` 를 돌려준다.
    pub(crate) fn push_event(&mut self, ev: &Event<'_>) -> bool {
        match ev {
            Event::Text(t) => {
                self.raw.push_str(t.as_ref());
                true
            }
            Event::GeneralRef(r) => {
                // 0.37 처럼 원문 `&name;` 형태로 되돌린다.
                self.raw.push('&');
                self.raw.push_str(r.as_ref());
                self.raw.push(';');
                true
            }
            _ => false,
        }
    }

    /// 누적된 텍스트 덩어리가 있으면 꺼낸다(비어 있으면 `None`).
    pub(crate) fn take(&mut self) -> Option<String> {
        if self.raw.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.raw))
        }
    }
}

/// 0.37 `BytesText::unescape()` 와 같은 규칙으로 원문 텍스트 덩어리를 해석한다.
/// 미지 엔티티·잘못된 문자 참조·미종결 `&` 는 오류 문자열로 돌려준다.
pub(crate) fn unescape(raw: &str) -> Result<String, String> {
    quick_xml::escape::unescape(raw)
        .map(|c| c.into_owned())
        .map_err(|e| e.to_string())
}
