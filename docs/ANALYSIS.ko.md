# 작업 분석과 클러스터 이력

[English](ANALYSIS.md) · [전체 명령](USAGE.ko.md)

## 제출 전

```bash
sgpu limits --json
sgpu free --partition gpu
sgpu fit 2 --nodes 2 --model h100 --vram 70 --cpus 8 --ram 64 --qos short --exclude gpu3,gpu4 --no-pin --explain
sgpu check train.sh --json
sgpu wait-free 2 --same-node --stable 3 --interval 10 --timeout 600 --notify bell
```

- `fit`의 GPU 수, CPU 수, RAM은 노드당 요청량입니다. VRAM은 GPU당 총 용량입니다. RAM과 VRAM은 GiB입니다. 여러 노드에 걸친 요청은 같은 파티션 안에서 후보를 고릅니다. `--exclude`에는 실제 노드 이름을 쉼표로 구분해 넣습니다. `--no-pin`은 제출 예시에서 `-w`를 생략합니다. 예시가 모델을 지정하려면 일치하는 Slurm GRES 타입이 필요합니다.
- `free`와 `fit`은 수집된 GPU 상태, Slurm 할당량과 게시된 CPU·메모리 기본값을 사용합니다. 정책이 없으면 확인 가능한 자원만 비교합니다. 예약, 제약 조건, 대기열 우선순위, 사용 중인 개인 한도와 사이트 정책까지 반영한 시작 보장은 할 수 없습니다. 모델이나 파티션을 완화한 대안은 별도로 표시합니다.
- `check`는 최대 1 MiB의 일반 파일에서 첫 실행문 앞의 `#SBATCH`를 검사합니다. 작업을 실행하거나 제출하지 않습니다. 노드, 태스크, CPU, GPU, 메모리, 시간, 파티션, QOS, 배열 로그 경로를 확인합니다. 변수나 복잡한 인용, 지원하지 않는 옵션은 경고합니다. 파티션 정책과 실시간 후보 비교는 최신 스냅샷이 있을 때만 가능합니다. 오류가 있으면 종료 코드 1입니다. 경고만 있으면 0입니다.
- `wait-free N`은 기본적으로 여러 노드의 가용 GPU를 합산합니다. `--same-node` 또는 `--qos`를 쓰면 한 노드에 N장이 필요합니다. `--nodes K`는 같은 파티션에 노드당 N장씩 K개 노드가 필요합니다. `--model`, `--partition`, `--vram`, `--cpus`, `--ram`, `--exclude`도 지원합니다. `--stable`은 서로 다른 게시 시각을 센 횟수입니다. `--interval`, `--timeout` 단위는 초입니다. 조건 충족은 0, 시간 초과는 124, Ctrl+C는 130입니다.

## 대기·실행 중

```bash
sgpu priority --mine
sgpu deps 12345
sgpu array 12345
sgpu explain 12345_7
sgpu nodes --partition gpu
sgpu top
sgpu health
sgpu watch free --interval 5 --count 12 --json
sgpu export --partition gpu > nodes.csv
```

`priority`는 `queue`와 같은 우선순위 정렬을 사용합니다. `deps`는 현재 대기열의 의존 작업을 최대 256개까지 따라갑니다. `array`는 현재 실행·대기 중인 배열 항목을 보여 줍니다. 압축된 범위는 그대로 표시될 수 있습니다. `explain`은 스케줄러가 보고한 사유와 자원 배치 추정을 구분합니다. 상세 정보가 비공개이면 노드 수를 1로 가정하며 CPU는 균등 배분으로 계산합니다.

`watch`는 게시된 데이터만 읽습니다. `free`, `top`, `health`, `nodes`를 지정할 수 있고 JSON 모드는 한 줄에 한 번의 관측을 기록합니다. CSV 내보내기는 노드 요약입니다. TUI에서 `e`를 누르면 현재 필터와 선택한 열을 적용한 전체 표가 현재 디렉터리 아래 `exports/`에 0600 권한으로 저장됩니다. 공유 쓰기가 허용된 내보내기 디렉터리는 거부합니다.

## 작업 완료 후

```bash
sgpu stats 12345_7 --json
sgpu diagnose 12345_7
sgpu compare 12345_7 12345_8
sgpu recommend 12345_7
```

새 수집기가 실행 중에 본 작업부터 통계를 제공합니다. 재시작 전의 과거 로그를 사용해 측정값을 복원하지 않습니다. 작업별 집계는 수집기 상태 디렉터리의 `job-history.json`에 0600으로 보관하고, 사용자별로 `stats-UID.json`을 해당 UID 소유의 0600 파일로 게시합니다. 일반 계정 수집기는 자기 UID만 기록합니다. 수집기는 복구 시 개인별 게시 파일을 읽지 않습니다. 최대 30일, 최근 10,000개 작업을 유지하고 보통 30초마다 변경 사항을 저장합니다. 기록에는 작업 이름, 원본 로그, 스크립트, 작업 경로가 들어가지 않습니다.

- GPU 사용률은 단독 할당 GPU 표본의 평균, 최대, 정수 백분율 기준 p95입니다. 여러 GPU의 최고·최저 사용률 차이도 기록합니다. 유휴 시간은 사용률 5% 이하인 GPU의 누적 초입니다.
- CPU 코어 수와 RAM은 해당 값이 모든 예상 노드에서 확인되는 시점에 합산합니다. 노드별 cgroup 최대 메모리의 합은 동시 최대치보다 클 수 있습니다. 누락값은 JSON에서 `null`입니다. 수집기 폴링 횟수는 독립적인 센서 측정 횟수와 다를 수 있습니다.
- `diagnose`는 본인의 최근 31일 실패 기록, 작업 표본, 소유권을 확인한 stderr 또는 합쳐진 로그의 마지막 64 KiB를 대조합니다. 원문은 출력하거나 저장하지 않습니다. 메모리 부족, CUDA, 시간 초과, 저장 공간, Xid, NCCL, Python 예외 등은 가능한 원인의 단서입니다.
- `recommend`는 단일 노드의 한 태스크를 가정합니다. 5회 이상 관측하고 해당 지표가 80% 이상 수집되면 최대값에 여유 25%를 더합니다. OOM이 관측되면 메모리 제안은 생략합니다. 제안은 자동 적용되지 않습니다.

## 운영 지표

```bash
sgpu trends 30 --json
sgpu energy 7
sgpu events 7
sgpu report 2026-12 --json
```

`cluster-history.json`은 작업과 사용자 식별자를 제외한 공개 집계입니다. 수집기는 약 60초마다 저장합니다. 로컬 날짜 기준 최대 90일, 파일 크기 32 MiB, 상태 전환 2,048건으로 제한합니다. 요일과 무관하게 같은 시각의 표본을 `hour_of_day`에 모읍니다. 파티션이 노드를 공유하면 파티션별 합계에 같은 장치가 포함될 수 있습니다. 클러스터 전체 합계에서는 한 번만 집계합니다.

전력량은 GPU 전력 표본으로 추정한 kWh입니다. 재시작, 수집 불가, 60초 초과 공백은 건너뜁니다. 관측 GPU 시간과 전력이 측정된 GPU 시간을 함께 확인하세요. 온도 85°C 이상 시간, ECC 카운터의 최댓값과 장치별 경고 시간도 확인할 수 있습니다. `events`는 스케줄러, 노드 가용성, 장치 경고의 변화를 기록합니다. 월간 리포트에는 보유한 기간의 측정치와 파티션별 대기 시간 중앙값, p95, 최댓값이 포함됩니다. [Prometheus 지표](METRICS.md)도 제공합니다.

## Slack

기존 [Slack 설정](ALERTS.md)에 다음 항목을 병합할 수 있습니다.

```json
{
  "free_alerts": [
    {
      "gpus": 2,
      "nodes": 1,
      "partition": "gpu",
      "model": "h100",
      "cpus": 8,
      "ram": 64,
      "vram": 70,
      "stable_sec": 60
    }
  ]
}
```

처음 64개 규칙을 평가합니다. 조건이 지정한 시간 동안 유지되면 채널에 한 번 알립니다. 조건이 해제된 뒤 다시 충족되어야 재알림 대상이 되며 기존 중복 억제 설정도 적용됩니다. 선택 필드인 `qos`로 정책을 필터링하고 `user`를 지정하면 `dm_users`에 등록된 사용자에게도 보냅니다. `wait-free --notify slack`은 현재 실행 계정에서 읽을 수 있는 설정으로만 일회성 채널 알림을 보냅니다.
