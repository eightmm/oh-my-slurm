# 명령과 조작법

[README](README.ko.md) · [English](USAGE.md)

모든 옵션과 단위는 `sgpu 명령 --help`에서 확인할 수 있습니다.

## 명령

### 클러스터 현황

| 명령 | 내용 |
|---|---|
| `sgpu` | 대화형 대시보드 |
| `sgpu once` | 텍스트 요약 한 번 출력 |
| `sgpu free --partition gpu` | 쓸 수 있는 GPU 합계와 한 노드의 최대 GPU 수 |
| `sgpu nodes` | 노드별 남은 GPU·CPU·RAM |
| `sgpu top` | 사용률 순 GPU 목록 |
| `sgpu health` | GPU 온도·전력·ECC·경고 (심한 순) |
| `sgpu watch free` | `free`·`nodes`·`top`·`health` 반복 출력 |
| `sgpu alloc` | 사용자 × 노드 할당표 (`--summary`, `--cpu`) |
| `sgpu users` | 사용자별 작업·GPU·CPU·RAM·I/O |
| `sgpu host` | 컨트롤러 CPU·메모리·디스크·네트워크 |
| `sgpu waste` | 할당됐지만 놀고 있는 GPU |

### 제출 전

| 명령 | 내용 |
|---|---|
| `sgpu guide` | 파티션·제한·제출 예시·서버 규칙 |
| `sgpu limits` | 파티션·QOS·내 계정 제한 |
| `sgpu fit 2 --model h100 --cpus 16 --ram 128` | 지금 들어갈 노드를 찾고 `sbatch` 예시 출력. 여러 노드는 `--nodes 2`, CPU 작업은 `--cpu-only` |
| `sgpu check train.sh` | 실행·제출 없이 `#SBATCH` 검사 |
| `sgpu wait-free 2 --same-node --notify bell` | GPU가 충분히 빌 때까지 대기 |

### 대기 중인 작업

| 명령 | 내용 |
|---|---|
| `sgpu queue --mine` | 대기 작업의 priority·대기 시간·이유 |
| `sgpu priority` | `queue`와 같은 화면 |
| `sgpu explain 12345` | 대기 이유와 노드별 여유 자원 |
| `sgpu deps 12345` | 이 작업이 기다리는 선행 작업 |
| `sgpu array 12345` | 배열 작업의 실행·대기 항목 |

### 내 작업

| 명령 | 내용 |
|---|---|
| `sgpu me` | 내 작업·노는 GPU·주간 사용량 |
| `sgpu logs 12345 -f` | stdout 따라가기, stderr는 `-e` 추가 |
| `sgpu failures --hours 24` | 실패·중단된 내 작업 |
| `sgpu stats 12345` | 측정한 GPU·CPU·RAM·VRAM 사용량 |
| `sgpu diagnose 12345` | 실패 단서와 확인할 점 |
| `sgpu recommend 12345` | 다음 실행용 `--mem`·`--cpus-per-task` 제안 |
| `sgpu compare 12345 12346` | 두 작업 비교 |

### 이력과 리포트

| 명령 | 내용 |
|---|---|
| `sgpu usage 7 --daily` | 사용자별·일별 GPU·CPU·RAM 시간 |
| `sgpu jobs 7 --user alice` | accounting 작업 목록과 대기 시간 |
| `sgpu trends 30` | 시간대·날짜·GPU 모델·파티션별 부하 |
| `sgpu energy 7` | GPU 전력량 추정 |
| `sgpu events 7` | 노드·스케줄러·GPU 상태 변화 |
| `sgpu report 2026-12` | 월간 리포트 (Markdown) |

`stats`, `diagnose`, `recommend`, `compare`, `trends`, `energy`, `events`는 2.6 수집기가
기록한 데이터가 필요합니다. [작업 분석과 클러스터 이력](ANALYSIS.ko.md)을 참고하세요.

### 운영

| 명령 | 내용 |
|---|---|
| `sgpu doctor` | 수집·프로세스 연결·공유 디렉터리 점검 |
| `sgpu welcome` | 게시된 데이터만 쓰는 [접속 화면](LOGIN.md) |
| `sgpu json` | 게시된 전체 스냅샷 |
| `sgpu export > nodes.csv` | 노드 요약 CSV |
| `sgpu bench` | [렌더링 성능 측정](PERFORMANCE.md) |
| `sgpu version` | 설치된 버전 |

### 단축 명령

| 단축 | 같은 명령 |
|---|---|
| `chkgpu` | `sgpu alloc` |
| `chkthread` | `sgpu alloc --cpu` |
| `chkqueue` | `sgpu queue` |
| `chkfail` | `sgpu failures` |

### 출력과 종료 코드

- 조회 명령은 대부분 `--json`을 지원합니다. JSON에는 색상 코드가 들어가지 않습니다.
- `alloc`, `queue`, `priority`, `failures`와 `chk*` 명령은 `--color auto|always|never`와 `NO_COLOR`를 지원하고 파이프에서는 색을 끕니다.
- `fit`은 맞는 노드가 없을 때, `check`는 스크립트에 오류가 있을 때 1로 종료합니다.
- `me`와 `waste`는 노는 GPU가 있으면 1로 종료합니다.
- `wait-free`는 조건 충족 0, 시간 초과 124, Ctrl+C 130으로 종료합니다.
- `failures`는 본인 작업만 UTC 종료 시각 기준으로 한 번 조회합니다. 취소·선점은 따로 표시하고 작업 step은 제외합니다. Slurm 19.05 이상에서 동작합니다.

## 대시보드

![M 키로 여는 내 대시보드](images/tui-dashboard.png)

### 화면

| 키 | 화면 |
|---|---|
| `1` GPU | GPU별 사용률·VRAM·사용자·남은 시간·상태 |
| `2` CPU | 노드별 CPU·RAM |
| `3` Usage | 7·14·30일 사용자별·일별 사용 시간 |
| `4` Jobs | 실행·대기 작업의 priority와 이유 |
| `5` Attention | 놀고 있거나 할당 없이 쓰는 GPU |
| `6` Users | 사용자별 자원 |
| `7` Host | 컨트롤러 자원과 해석 기준 |
| `8` Partitions | 파티션별 여유량과 대기열 |

### 키

| 키 | 동작 |
|---|---|
| `Tab` / `←` / `→` | 화면 전환 |
| `s` / `S` · `↕` 클릭 | 정렬 변경 · 역순 |
| `/` · `Ctrl+U` · `0` | 검색 (두벌식 한글 입력 가능) · 입력 지우기 · 필터 초기화 |
| `u` / `p` / `m` | 사용자 / 파티션 / 강조한 계정으로 필터 |
| `U` / `P` | 목록에서 사용자 / 파티션 선택 |
| `i` | 빈 GPU만 보기 |
| `v` · `D` | Jobs: 전체·실행·대기, Usage: 사용자별·일별 · 사용량 기간 |
| `Enter` / 더블클릭 | 상세 열기, `1`–`9`·`Tab`으로 Summary·Raw·Script·StdOut·StdErr 전환 |
| `a` / 우클릭 | Actions 메뉴 |
| `J` · `Esc` | 관련 작업 · 이전 화면 |
| `E` / `F` | 선택한 대기 작업 설명 / 24시간 내 실패 작업 |
| `h` · `n` · `x` | 내 작업 이력 · 작업 지켜보기 · 확인 후 본인 작업 취소 |
| `f` / `w` | 현재 필터의 여유량 / 노는 GPU |
| `M` | 내 작업·사용량·실패를 한 화면에 표시 |
| `t` | 5분 추세 |
| `Space` / `z` · `[` / `]` | 노드 접기 / 전체 접기 · 이전 / 다음 노드 |
| `C` | 열 설정: `↑↓` 선택, `Space` 표시, `←→` 이동, `0` 자동, `Enter` 닫기 |
| `d` / `H` / `L` | 상세 열 / 상단 숨김 / 촘촘한 행 |
| `B` / `r` | 갱신 일시정지 / 바로 갱신 |
| `e` | 보이는 표를 `exports/`에 JSON으로 저장 |
| `?` / `q` | 도움말 / 종료 |

상세와 로그에서는 `/`로 찾고 `n` / `N`으로 이동합니다. `f`는 실시간 로그를 따라가고,
`Space` / `b`, `PgUp` / `PgDn`, `g` / `G`, 휠로 스크롤합니다.

탭, 행, `↕` 표시 헤더, 필터 칩, 자원 패널, GPU 지도, 하단 버튼을 모두 클릭할 수 있습니다.
터미널 글자를 복사하려면 Shift를 누른 채 드래그하세요.

`sgpu --highlight-user alice`로 다른 계정을 강조할 수 있습니다. 권한은 실행한 계정을 따릅니다.

마지막 탭·정렬·Jobs 필터·열·배치는 `~/.sgpu/ui/preferences.json`에 저장합니다.
검색어·계정 필터·로그는 저장하지 않습니다.

### 표시 읽기

| 표시 | 뜻 |
|---|---|
| `●` `○` | 사용 중 · 비어 있음 |
| `!` `◇` | 할당됐지만 놀고 있음 · 작업 없이 메모리만 점유 |
| `×` | 할당 없이 도는 GPU 프로세스 |
| `?` | 값 없음, 빈 자원으로 세지 않음 |
| `~` | 일부 노드만 수집됨 |
| `CAP` | 전력 상한 때문에 클록이 낮아짐, 단독으로는 장애가 아님 |

Users의 네트워크와 load는 노드 전체 값입니다. priority는 점수이며 대기 순번이 아닙니다.
여유량과 시작 시각은 추정치이고 실제 승인은 Slurm이 결정합니다. 자세한 기준은
[지표 해석](PUSH.md#resource-views)을 참고하세요.
