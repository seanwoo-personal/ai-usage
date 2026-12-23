# Rust와 AppKit으로 통합하는 이유

2026-12-13, 개발 브랜치. Rust의 objc2로 AppKit을 직접 호출합니다. 메뉴와 번역에 별도 브라우저 프로세스가 필요 없고 기존 앱의 상태 항목, 팝오버, 보안 입력과 시스템 접근성을 사용할 수 있습니다. Rust로 바꿔도 AppKit과 시스템 서비스 메모리는 남습니다. 19시간 사용한 두 앱의 56MB와 비교할 때에는 가짜 응답을 쓴 시간과 실제 연동 여부를 따로 기록합니다.

Swift는 비교 시험용으로 유지합니다. 실행 제품에 Swift 모듈을 넣지 않습니다. CLI와 MCP는 GUI 초기화 전에 분기합니다. 하나의 앱에서 0.5초 주기로 측정하되 느린 작업은 메뉴 이벤트 처리를 막지 않아야 합니다. 사용량과 번역 내용을 분리하고 status.json에 번역문과 인증값을 넣지 않습니다.

[Anthropic 모델 목록](https://platform.claude.com/docs/en/models/overview)과 [가격](https://platform.claude.com/docs/en/about-claude/pricing)을 2026-12-13에 확인했습니다. 짧은 번역에서 백만 토큰당 입력과 출력은 Haiku 5.5가 $0.10과 $0.50, Sonnet 5.5가 $2와 $10입니다. 실제 계정별 사용 가능 여부는 확인하지 않았습니다.
