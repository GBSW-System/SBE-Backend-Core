-- 로컬 전용 최초 관리자 생성 API의 누적 사용 횟수. 성공한 생성만 세며 행은 하나뿐이다.
-- CHECK 제약이 동시 요청과 재시작에도 2회 초과를 DB 수준에서 막는다.
CREATE TABLE bootstrap_account_quota (
    singleton boolean PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    used integer NOT NULL DEFAULT 0 CHECK (used BETWEEN 0 AND 2)
);
INSERT INTO bootstrap_account_quota DEFAULT VALUES;
