
---

### 받을 파일

- Windows (64비트): `rust-pane-*-windows-x86_64.zip` — 압축을 풀고 `rust-pane.exe` 실행
- macOS 11 이상 (Apple Silicon·Intel 공용): `rust-pane-*-macos-universal.dmg` — 열어서 `rust-pane`을 `Applications`로 끌어 놓기 (`.zip`도 같은 앱)

### 서명되지 않은 앱 열기

이 릴리스는 코드 서명·공증을 하지 않았습니다. 처음 한 번만 아래처럼 열어 주세요.

- **Windows**: "Windows의 PC 보호" 창이 뜨면 **추가 정보 → 실행**.
- **macOS**: 처음 열 때 차단되면 **시스템 설정 → 개인정보 보호 및 보안**에서 rust-pane의 **그래도 열기**를 누르고 다시 엽니다. 또는 터미널에서 `xattr -dr com.apple.quarantine /Applications/rust-pane.app`.
