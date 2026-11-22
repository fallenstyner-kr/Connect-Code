# Plan 131 auto-drive loop notes

자동 구동 루프의 모든 재시도는 영속 상태와 사용자 중단을 구분해야 한다.

- `ExecutionJournal`이 남아 있어도 이미 terminal인 plan/goal은 재개하지 않고 journal marker만 제거한다.
- ralph는 strict interactive goal policy를 상속하지 않는다. verifier가 없거나 bounded pause가 발생해도 optional verification stage를 실패로 위장하지 않는다.
- launch guard는 작업 레코드 생성보다 먼저 평가한다. guard hit는 retry가 아니라 user-gate/stop-and-report이며 같은 drive에서 다시 호출하지 않는다.
- `stepCount`는 updateRevision/dedup의 단조 카운터이므로 resume에서 0으로 되돌리지 않는다. 필요한 경우 `stepBudget`만 명시적으로 늘린다.
- `/cancel`은 queue 항목이 아니라 현재 `AbortSignal`을 깨우는 인터럽트다. 사용자 abort는 failed로 바꾸지 않고 paused/user_cancelled로 보존한다.
- `request_incompatible` failover는 descriptor로 capability가 다름을 증명할 때 한 번만 허용한다. 동질 후보 반복은 결정적 오류를 증폭시키므로 금지한다.
