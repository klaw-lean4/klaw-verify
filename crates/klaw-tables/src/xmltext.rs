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

/// quick-xml 0.43 은 `Error`·`EscapeError` 의 `Display` 에서 범주만 적고
/// 구체적 원인(`0x0 character is not permitted in XML`, `unexpected number sign` 등)을
/// `std::error::Error::source()` 사슬로 옮겼다. `Display` 문자열 뒤에 `source()` 사슬의
/// 원인을 `: ` 로 이어 붙여 0.42 수준의 진단 정보를 복원한다 (#257).
///
/// 바깥 `Display` 에 남은 범위 정보(`at 2..5:`)는 그대로 두고 원인만 덧붙인다.
pub(crate) fn error_chain(e: &dyn std::error::Error) -> String {
    let mut msg = e.to_string();
    let mut src = e.source();
    while let Some(cause) = src {
        msg.push_str(": ");
        msg.push_str(&cause.to_string());
        src = cause.source();
    }
    msg
}

/// 0.37 `BytesText::unescape()` 와 같은 규칙으로 원문 텍스트 덩어리를 해석한다.
/// 미지 엔티티·잘못된 문자 참조·미종결 `&` 는 원인을 포함한 오류 문자열로 돌려준다.
pub(crate) fn unescape(raw: &str) -> Result<String, String> {
    quick_xml::escape::unescape(raw)
        .map(|c| c.into_owned())
        .map_err(|e| error_chain(&e))
}
