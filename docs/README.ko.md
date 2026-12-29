<div align="center">

# Oh My Slurm

**Slurm 클러스터의 모니터링·진단·일상 작업을 한곳에서.**

GPU · CPU · RAM · 작업 · 사용자 · 알림

[![CI](https://github.com/eightmm/oh-my-slurm/actions/workflows/test.yml/badge.svg?branch=main)](https://github.com/eightmm/oh-my-slurm/actions/workflows/test.yml)
[![Rust](https://img.shields.io/badge/Rust-1.93%2B-CE422B?logo=rust)](https://github.com/eightmm/oh-my-slurm/blob/main/Cargo.toml)
[![Linux](https://img.shields.io/badge/Linux-2D6A4F?logo=linux&logoColor=white)](#build-and-install)

[기능](#할-수-있는-일) · [설치](#build-and-install) · [전체 명령](USAGE.ko.md) · [가이드](#가이드) · [English](../README.md)

</div>

`sgpu` 하나로 누가 어떤 GPU를 쓰는지, 무엇이 비어 있는지, 작업이 왜 대기 중인지, 지난 작업이
자원을 얼마나 썼는지 볼 수 있습니다. 각 노드가 공유 디렉터리에 게시한 데이터를 읽으므로
대시보드를 열어도 노드에 접속하지 않습니다.

## 할 수 있는 일

| 하고 싶은 일 | 명령 |
|---|---|
| 클러스터 전체를 실시간으로 보기 | `sgpu` |
| 누가 무엇을 쓰는지 보기 | `sgpu alloc` · `sgpu users` |
| 빈 GPU 찾기 | `sgpu free` · `sgpu fit 2 --model h100` |
| GPU가 빌 때까지 기다리기 | `sgpu wait-free 2 --same-node --notify bell` |
| 제출 전에 스크립트 검사 | `sgpu check train.sh` |
| 내 작업이 왜 대기 중인지 보기 | `sgpu explain 12345` · `sgpu queue --mine` |
| 작업 출력 보기 | `sgpu logs 12345 -f` |
| 작업이 왜 실패했는지 보기 | `sgpu failures` · `sgpu diagnose 12345` |
| 다음 작업 크기 정하기 | `sgpu stats 12345` · `sgpu recommend 12345` |
| 사용량·전력량 돌아보기 | `sgpu usage 7` · `sgpu trends 30` · `sgpu energy 7` |
| 이 클러스터의 제한 확인 | `sgpu guide` · `sgpu limits` |
| 알림과 지표 받기 | [Slack](ALERTS.md) · [Prometheus](METRICS.md) |

`fit`은 고쳐 쓸 수 있는 제출 명령을 출력합니다.

```console
$ sgpu fit 4 --model h100 --cpus 32 --ram 200
...
sbatch -p gpu --gres=gpu:h100:4 -w gpu03 --cpus-per-task=32 --mem=204800M your_job.sh
```

기존 단축 명령 `chkgpu`, `chkthread`, `chkqueue`, `chkfail`도 그대로 쓸 수 있습니다.
[전체 명령](USAGE.ko.md#명령)을 참고하세요.

## 화면 예시

![자원 막대, 노드 지도와 GPU별 사용자를 보여 주는 GPU 화면](images/tui-gpu.png)

*예시 데이터로 만든 화면입니다. 이름·호스트·작업은 모두 가상입니다.*

![priority·대기 시간·대기 이유를 보여 주는 Jobs 화면](images/tui-jobs.png)

<details>
<summary>다른 화면: 파티션 · 사용자 · 사용량 · 호스트 · 접속 화면 · 80열</summary>

**파티션**

![파티션](images/tui-partitions.png)

**사용자**

![사용자](images/tui-users.png)

**7일 사용량**

![7일 사용량](images/tui-usage.png)

**컨트롤러 호스트**

![컨트롤러 호스트](images/tui-host.png)

**접속 화면 (`sgpu welcome`)**

![접속 화면 (`sgpu welcome`)](images/cli-welcome.png)

**80열 터미널의 Jobs**

![80열 터미널의 Jobs](images/tui-jobs-narrow.png)

</details>

## Build and install

```bash
curl -fsSL https://raw.githubusercontent.com/eightmm/oh-my-slurm/refs/heads/main/bootstrap.sh | sudo bash
```

마스터에서 root로 실행합니다. Linux·git·C 컴파일러가 필요하며 Rust는 필요 시
준비합니다. 다시 실행하면 기존 경로·상태·Slack 설정을 유지하며 업그레이드합니다.
같은 명령이 노드 agent 갱신도 확인하고, 구형 agent는 기존 관리자 SSH 권한으로
최초 전환합니다. 실패한 노드는 목록과 실패 종료 코드로 표시합니다.
일반 사용자는 `sgpu`를 실행하면 됩니다.

각 노드는 공유 파일시스템에 결과를 게시하며 설치 후에는 자동 업데이트를 받습니다.
[노드 설정 가이드](PUSH.md)에 공유 경로·관리자 SSH/원격 sudo·호환성 조건이 있습니다.
`--local-only`는 노드 업데이트를 게시하지 않고 마스터만 갱신합니다.
처음 설치하면 [접속 화면](LOGIN.md#installed-login-screen)도 추가합니다.
업그레이드에서는 `--login`을 줄 때만 추가하며 `--no-login`은 추가하지 않습니다.

## 대시보드 키

| 키 | 동작 |
|---|---|
| `1`–`8` | GPU · CPU · Usage · Jobs · Attention · Users · Host · Partitions |
| `Enter` / `a` | 선택한 행의 상세 / 작업 메뉴 |
| `s` · `/` · `0` | 정렬 · 검색 · 필터 초기화 |
| `m` / `M` | 내 작업만 보기 / 내 대시보드 |
| `E` / `F` | 대기 이유 / 최근 실패 작업 |
| `f` / `w` | 여유량 / 노는 GPU |
| `?` / `q` | 도움말 / 종료 |

모두 마우스로도 조작할 수 있습니다. [전체 키와 표시](USAGE.ko.md#대시보드)를 참고하세요.

## 가이드

| 가이드 | 내용 |
|---|---|
| [명령과 조작법](USAGE.ko.md) | 모든 명령·키·표시·종료 코드 |
| [작업 분석과 클러스터 이력](ANALYSIS.ko.md) | 통계 수집·보관·해석 방법 |
| [노드 설정·업그레이드](PUSH.md) | 공유 경로·서비스·설정·문제 해결 |
| [접속 화면](LOGIN.md) | 전체 화면·짧은 요약·MOTD 연결 |
| [Slack 알림](ALERTS.md) | Bot 설정·일별 스레드·소유자 DM·빈 GPU 조건 |
| [Prometheus 지표](METRICS.md) | Textfile 출력·알림 규칙 |
| [혼합 클러스터 호환성](COMPATIBILITY.md) | Slurm 버전·GPU/드라이버 폴백·네이티브 바이너리 범위 |
| [성능 검사](PERFORMANCE.md) | 스냅샷 재생·대규모 대기열 벤치마크 |

## 알아둘 점

- 여유량과 시작 시각은 추정치입니다. 실제 시작은 Slurm이 결정합니다.
- `?`는 값 없음, `~`는 일부만 수집됨을 뜻합니다. 오래된 데이터는 빈 자원으로 세지 않습니다.
- 설치 기본값은 작업 로그 끝부분과 정제된 상세를 snapshot 독자에게 공개합니다.
  `SGPU_SHARE_LOGS=0` / `SGPU_SHARE_JOB_DETAILS=0`으로 끌 수 있으며 스크립트는 선택 공개입니다.
- 이전 이름은 `slurm-gpu-tui`입니다. 기존 명령·설정·설치 경로는 그대로 동작합니다.

검사: `bash scripts/check.sh` · [버그 제보](https://github.com/eightmm/oh-my-slurm/issues) · [기여](https://github.com/eightmm/oh-my-slurm/pulls) · [Star](https://github.com/eightmm/oh-my-slurm/stargazers)
