//! 시간표 서비스 전용 DB에 승인된 학급 명단만 동기화한다.
//! SBE_API_URL, SBE_SERVICE_TOKEN, TIMETABLE_DATABASE_URL을 설정한다.
//! cargo run --example roster_consumer -- --once 는 스냅샷과 변경분의 마지막 페이지까지 처리한다.
#[path = "support/core_url.rs"]
mod core_url;

use anyhow::{Context, Result, bail, ensure};
use time::OffsetDateTime;
use reqwest::{Client, Method, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use sqlx::{PgConnection, PgPool};
use std::{env, time::Duration};
use uuid::Uuid;

/// 코어가 발급한 명단 스냅샷 식별자, 이후 변경을 읽을 시작 커서와 사용 기한이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    snapshot_id: Uuid,
    change_cursor: i64,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}
/// 학적 행과 다음 커서, 뒤에 더 읽을 페이지가 있는지를 나타내는 응답이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    entries: Vec<Entry>,
    next_cursor: i64,
    has_more: bool,
}
/// 등록 이력 한 건의 처리 방식과 리비전, 현재 공개가 허용된 학생·배정 필드다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    operation: Operation,
    enrollment_id: i64,
    revision: i64,
    student_id: Option<i64>,
    academic_year: Option<i32>,
    class_id: Option<i64>,
    student_number: Option<i32>,
    status: Option<String>,
}
/// 명단에 추가·변경할 행과 기존 공개 목록에서 제거할 행을 구분한다.
#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Operation {
    Upsert,
    Remove,
}
/// 스냅샷 ID·진행 커서·공개 여부·만료 여부를 읽어 중단된 동기화를 재개하기 위한 상태다.
#[derive(sqlx::FromRow)]
struct Checkpoint {
    snapshot_id: Option<Uuid>,
    page_cursor: i64,
    published: bool,
    expired: bool,
}
/// 정상 응답, 접근 권한 거부, 스냅샷을 다시 발급해야 하는 상황을 구분한다.
enum Remote<T> {
    Ok(T),
    Denied(StatusCode),
    Reset,
}
/// 코어의 기본 URL, 서비스 계정 토큰과 HTTP 클라이언트를 함께 가진 명단 조회 클라이언트다.
struct Feed {
    base: Url,
    token: String,
    client: Client,
}
impl Feed {
    /// 코어에 서비스 인증을 붙여 요청하고 정상 본문을 지정한 타입으로 읽는다. 권한 거부와 만료된 페이지는 서로 다른 복구 결과로 구분한다.
    async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        after: Option<i64>,
    ) -> Result<Remote<T>> {
        let mut url = self.base.join(path)?;
        if let Some(cursor) = after {
            url.query_pairs_mut()
                .append_pair("after", &cursor.to_string())
                .append_pair("limit", "100");
        }
        let response = self
            .client
            .request(method, url)
            .bearer_auth(&self.token)
            .send()
            .await?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Ok(Remote::Denied(response.status()))
            }
            StatusCode::BAD_REQUEST
            | StatusCode::NOT_FOUND
            | StatusCode::GONE
            | StatusCode::CONFLICT
                if after.is_some() =>
            {
                Ok(Remote::Reset)
            }
            status if status.is_success() => Ok(Remote::Ok(response.json().await?)),
            status => bail!("명단 API 응답 오류 ({status})"),
        }
    }
}
/// 작업용·공개 명단을 비우고 체크포인트를 초기화해 이전 권한 범위의 자료가 남지 않도록 한다.
async fn clear(tx: &mut PgConnection) -> Result<()> {
    sqlx::query("DELETE FROM timetable_roster_stage")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM timetable_roster_rows")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE timetable_roster_checkpoint SET verified_until=NULL,snapshot_id=NULL,snapshot_expires_at=NULL,watermark=0,page_cursor=0,published=false WHERE singleton").execute(tx).await?;
    Ok(())
}
/// 동기화 루프에 다음 페이지 진행, 현재까지 완료, 스냅샷 재발급 또는 권한 거부를 알린다.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    More,
    CaughtUp,
    Reset,
    Denied(StatusCode),
}
/// 스냅샷은 검증한 행을 작업 테이블에 쌓고 변경분은 더 높은 리비전만 적용한다. 삭제 표식에도 리비전을 남겨 오래된 행의 재등장을 막는다.
async fn apply_entries(tx: &mut PgConnection, snapshot: bool, entries: Vec<Entry>) -> Result<()> {
    let sql = if snapshot {
        "INSERT INTO timetable_roster_stage(enrollment_id,revision,student_id,academic_year,class_id,student_number,status)
         VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(enrollment_id) DO NOTHING"
    } else {
        "INSERT INTO timetable_roster_rows AS current(enrollment_id,revision,student_id,academic_year,class_id,student_number,status)
         VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(enrollment_id) DO UPDATE SET revision=excluded.revision,
         student_id=excluded.student_id,academic_year=excluded.academic_year,class_id=excluded.class_id,
         student_number=excluded.student_number,status=excluded.status WHERE excluded.revision>current.revision"
    };
    for row in entries {
        ensure!(
            row.enrollment_id > 0 && row.revision >= 0,
            "잘못된 학적 식별자 또는 리비전입니다."
        );
        let visible = matches!(row.operation, Operation::Upsert);
        ensure!(
            !snapshot || visible,
            "스냅샷에는 현재 학적만 포함할 수 있습니다."
        );
        if visible {
            ensure!(
                row.student_id.is_some_and(|v| v > 0)
                    && row.class_id.is_some_and(|v| v > 0)
                    && row.academic_year.is_some_and(|v| (0..=65535).contains(&v))
                    && row.status.as_deref() == Some("ENROLLED")
                    && row.student_number.is_none_or(|v| (1..=65535).contains(&v)),
                "학적 필드가 잘못되었습니다."
            );
        }
        // 삭제 표식은 리비전만 남겨 늦게 재전달된 이전 명단이 복원되지 않게 한다.
        sqlx::query(sql)
            .bind(row.enrollment_id)
            .bind(row.revision)
            .bind(row.student_id.filter(|_| visible))
            .bind(row.academic_year.filter(|_| visible))
            .bind(row.class_id.filter(|_| visible))
            .bind(row.student_number.filter(|_| visible))
            .bind(row.status.filter(|_| visible))
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}
/// 체크포인트를 잠근 채 스냅샷 발급 또는 한 페이지 처리를 진행한다. 마지막 스냅샷 페이지에서만 명단을 공개하며 커서를 같은 트랜잭션에 저장한다.
async fn step(pool: &PgPool, feed: &Feed) -> Result<Step> {
    let mut tx = pool.begin().await?;
    // 한 페이지를 가져오는 동안만 잠가서 병렬 소비자가 같은 커서를 앞질러 기록하지 않게 한다.
    let point:Checkpoint=sqlx::query_as("SELECT snapshot_id,page_cursor,published,COALESCE(snapshot_expires_at<=clock_timestamp(),false) AS expired
        FROM timetable_roster_checkpoint WHERE singleton FOR UPDATE").fetch_one(&mut *tx).await?;
    let outcome = if point.expired {
        clear(&mut tx).await?;
        Step::Reset
    } else if let Some(id) = point.snapshot_id {
        let suffix = if point.published { "/changes" } else { "" };
        let path = format!("service-account/roster/snapshots/{id}{suffix}");
        match feed
            .request::<Page>(Method::GET, &path, Some(point.page_cursor))
            .await?
        {
            Remote::Denied(status) => {
                clear(&mut tx).await?;
                Step::Denied(status)
            }
            Remote::Reset => {
                clear(&mut tx).await?;
                Step::Reset
            }
            Remote::Ok(page) => {
                ensure!(
                    page.next_cursor >= point.page_cursor
                        && (page.entries.is_empty() && !page.has_more
                            || page.next_cursor > point.page_cursor)
                        && (!page.has_more || !page.entries.is_empty())
                        && page.entries.len() <= 100,
                    "유효하지 않은 페이지 커서입니다."
                );
                sqlx::query("UPDATE timetable_roster_checkpoint SET verified_until=LEAST(snapshot_expires_at,statement_timestamp()+interval '90 seconds') WHERE singleton").execute(&mut *tx).await?;
                apply_entries(&mut tx, !point.published, page.entries).await?;
                if !point.published && !page.has_more {
                    // 예전 버전이 보관한 배정은 완성된 승인 범위 스냅샷으로만 복구한다.
                    sqlx::query("UPDATE timetable_placements p SET class_id=r.class_id, revision=r.revision, needs_reconciliation=false
                        FROM timetable_roster_stage r WHERE p.needs_reconciliation AND p.student_id=r.student_id
                        AND p.academic_year=r.academic_year AND p.revision<=r.revision")
                        .execute(&mut *tx).await?;
                    sqlx::query("DELETE FROM timetable_roster_rows")
                        .execute(&mut *tx)
                        .await?;
                    sqlx::query(
                        "INSERT INTO timetable_roster_rows SELECT * FROM timetable_roster_stage",
                    )
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query("DELETE FROM timetable_roster_stage")
                        .execute(&mut *tx)
                        .await?;
                    sqlx::query("UPDATE timetable_roster_checkpoint SET published=true,page_cursor=watermark WHERE singleton").execute(&mut *tx).await?;
                    Step::More
                } else {
                    sqlx::query(
                        "UPDATE timetable_roster_checkpoint SET page_cursor=$1 WHERE singleton",
                    )
                    .bind(page.next_cursor)
                    .execute(&mut *tx)
                    .await?;
                    if page.has_more {
                        Step::More
                    } else {
                        Step::CaughtUp
                    }
                }
            }
        }
    } else {
        match feed
            .request::<Snapshot>(Method::POST, "service-account/roster/snapshots", None)
            .await?
        {
            Remote::Ok(snapshot) => {
                ensure!(snapshot.change_cursor >= 0, "잘못된 변경 시작 커서입니다.");
                clear(&mut tx).await?;
                let saved=sqlx::query("UPDATE timetable_roster_checkpoint SET snapshot_id=$1,watermark=$2,snapshot_expires_at=$3
                    WHERE singleton AND $3>clock_timestamp()")
                    .bind(snapshot.snapshot_id).bind(snapshot.change_cursor).bind(snapshot.expires_at).execute(&mut *tx).await?;
                if saved.rows_affected() == 1 {
                    Step::More
                } else {
                    Step::Reset
                }
            }
            Remote::Denied(status) => {
                clear(&mut tx).await?;
                Step::Denied(status)
            }
            Remote::Reset => unreachable!("only issued for page requests"),
        }
    };
    // HTTP 요청을 기다리는 동안 스냅샷이 만료될 수도 있다.
    let outcome=if matches!(outcome,Step::More|Step::CaughtUp) && sqlx::query_scalar::<_,bool>(
        "SELECT snapshot_expires_at<=clock_timestamp() FROM timetable_roster_checkpoint WHERE singleton")
        .fetch_one(&mut *tx).await?{
        clear(&mut tx).await?;
        Step::Reset
    }else{outcome};
    tx.commit().await?;
    Ok(outcome)
}
/// 코어 주소와 시간표 DB 설정을 읽어 명단 동기화를 시작한다. 단발 모드에서는 남은 페이지까지 읽고, 상시 모드에서는 새 변경을 기다린다.
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let once = args.as_slice() == ["--once"];
    ensure!(once || args.is_empty(), "사용법: roster_consumer [--once]");
    let base = core_url::core_api_base(&env::var("SBE_API_URL")?)?;
    let token = env::var("SBE_SERVICE_TOKEN").context("서비스 토큰이 필요합니다.")?;
    ensure!(
        !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()),
        "서비스 토큰을 확인하세요."
    );
    let feed = Feed {
        base,
        token,
        client: Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()?,
    };
    let pool = PgPool::connect(&env::var("TIMETABLE_DATABASE_URL")?).await?;
    sqlx::migrate!("./examples/timetable_migrations")
        .run(&pool)
        .await?;
    let mut resets = 0;
    loop {
        match step(&pool, &feed).await {
            Ok(Step::More) => continue,
            Ok(Step::CaughtUp) if once => return Ok(()),
            Ok(Step::CaughtUp) => {
                resets = 0;
            }
            Ok(Step::Reset) => {
                resets += 1;
                ensure!(
                    !once || resets <= 3,
                    "명단 스냅샷을 다시 발급할 수 없습니다."
                );
            }
            Ok(Step::Denied(status)) if once => {
                bail!("명단 접근이 거부되어 로컬 명단을 비웠습니다 ({status}).")
            }
            Ok(Step::Denied(_)) => {
                eprintln!("명단 접근이 거부되어 로컬 명단을 비웠습니다.");
            }
            Err(err) if once => return Err(err),
            Err(_) => eprintln!("명단 요청을 처리할 수 없어 저장된 커서에서 다시 시도합니다."),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path, query_param},
    };

    /// 삽입·갱신 이벤트를 모의할 학적 ID와 리비전, 학생 배정 정보가 있는 JSON 행을 만든다.
    fn row(id: i64, rev: i64) -> Value {
        json!({"operation":"UPSERT","enrollmentId":id,"revision":rev,"studentId":id+100,"academicYear":2026,
            "classId":7,"studentNumber":4,"status":"ENROLLED"})
    }
    /// 기본 주소에 프록시 경로가 있거나 코어 경로가 이미 붙어 있어도 같은 서비스 계정 URL로 결합되는지 확인한다.
    #[test]
    fn core_urls_keep_the_api_namespace_and_proxy_prefix() -> Result<()> {
        for base in [
            "https://school.test/proxy",
            "https://school.test/proxy/api/sbe/",
        ] {
            let url = core_url::core_api_base(base)?.join("service-account/ports")?;
            assert_eq!(
                url.as_str(),
                "https://school.test/proxy/api/sbe/service-account/ports"
            );
        }
        assert!(core_url::core_api_base("http://school.test").is_err());
        assert!(core_url::core_api_base("https://school.test/?key=example").is_err());
        Ok(())
    }

    /// 격리된 모의 HTTP 서버를 대상으로 동작할 명단 클라이언트를 구성한다.
    fn mock_feed(server: &MockServer) -> Feed {
        Feed {
            base: core_url::core_api_base_with_policy(&server.uri(), true).unwrap(),
            token: "fixture".into(),
            client: Client::new(),
        }
    }
    const START: &str = "/api/sbe/service-account/roster/snapshots";
    /// 서비스 인증과 요청 커서를 검사하는 모의 페이지 응답을 지정 경로에 등록한다.
    async fn mount_page(server: &MockServer, url: &str, after: i64, response: ResponseTemplate) {
        Mock::given(method("GET"))
            .and(path(url))
            .and(query_param("after", after.to_string()))
            .and(query_param("limit", "100"))
            .and(header("Authorization", "Bearer fixture"))
            .respond_with(response)
            .mount(server)
            .await;
    }
    /// 테스트할 학적 행, 다음 커서와 마지막 페이지 여부를 코어 응답 형태로 만든다.
    fn page(rows: Vec<Value>, cursor: i64, more: bool) -> ResponseTemplate {
        ResponseTemplate::new(200)
            .set_body_json(json!({"entries":rows,"nextCursor":cursor,"hasMore":more}))
    }
    /// 동기화가 공개한 명단의 행 수를 읽어 중간 페이지가 노출되는지 확인할 수 있게 한다.
    async fn count(pool: &PgPool) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT count(*) FROM timetable_roster_live")
                .fetch_one(pool)
                .await?,
        )
    }
    /// 페이지를 모두 받은 뒤에만 스냅샷을 공개하고 저장한 커서에서 변경을 이어받으며 범위가 바뀌면 명단을 폐기하는지 확인한다.
    #[sqlx::test(migrations = "./examples/timetable_migrations")]
    async fn pages_publish_atomically_resume_and_purge_on_scope_change(pool: PgPool) -> Result<()> {
        let server = MockServer::start().await;
        let id = Uuid::new_v4();
        let url = format!("{START}/{id}");
        let changes = format!("{url}/changes");
        Mock::given(method("POST"))
            .and(path(START))
            .and(header("Authorization", "Bearer fixture"))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(json!({"snapshotId":id,"changeCursor":90,
                "expiresAt":(OffsetDateTime::now_utc()+time::Duration::hours(1)).format(&time::format_description::well_known::Rfc3339).unwrap()})),
            )
            .expect(1)
            .mount(&server)
            .await;
        mount_page(&server, &url, 0, page(vec![row(3, 1)], 3, true)).await;
        mount_page(&server, &url, 3, page(vec![row(4, 7)], 4, false)).await;
        mount_page(
            &server,
            &changes,
            90,
            page(
                vec![json!({"operation":"REMOVE","enrollmentId":3,"revision":4})],
                91,
                true,
            ),
        )
        .await;
        // 늦게 재전달된 낮은 리비전으로 삭제한 명단을 복원할 수 없다.
        mount_page(
            &server,
            &changes,
            91,
            page(vec![row(3, 2), row(4, 8)], 95, false),
        )
        .await;
        mount_page(&server, &changes, 95, ResponseTemplate::new(404)).await;
        assert_eq!(step(&pool, &mock_feed(&server)).await?, Step::More);
        assert_eq!(step(&pool, &mock_feed(&server)).await?, Step::More);
        assert_eq!(count(&pool).await?, 0);
        assert_eq!(step(&pool, &mock_feed(&server)).await?, Step::More);
        assert_eq!(count(&pool).await?, 2);
        assert_eq!(step(&pool, &mock_feed(&server)).await?, Step::More);
        assert_eq!(count(&pool).await?, 1);
        assert_eq!(step(&pool, &mock_feed(&server)).await?, Step::CaughtUp);
        assert_eq!(
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT enrollment_id,revision FROM timetable_roster_live"
            )
            .fetch_one(&pool)
            .await?,
            (4, 8)
        );
        assert_eq!(step(&pool, &mock_feed(&server)).await?, Step::Reset);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM timetable_roster_rows")
                .fetch_one(&pool)
                .await?,
            0
        );
        Ok(())
    }
    /// 일시적 페이지 실패는 커서를 보존하지만 권한 거부 응답은 공개 명단까지 비우는지 검증한다.
    #[sqlx::test(migrations = "./examples/timetable_migrations")]
    async fn failed_page_keeps_cursor_and_denial_clears_all_data(pool: PgPool) -> Result<()> {
        let server = MockServer::start().await;
        let feed = mock_feed(&server);
        let id = Uuid::new_v4();
        sqlx::query("UPDATE timetable_roster_checkpoint SET snapshot_id=$1,snapshot_expires_at=now()+interval '1 hour',published=true,page_cursor=9")
            .bind(id).execute(&pool).await?;
        let url = format!("{START}/{id}/changes");
        mount_page(
            &server,
            &url,
            9,
            page(
                vec![
                    row(2, 1),
                    json!({"operation":"UPSERT","enrollmentId":3,"revision":1}),
                ],
                11,
                false,
            ),
        )
        .await;
        assert!(step(&pool, &feed).await.is_err());
        assert_eq!(count(&pool).await?, 0);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT page_cursor FROM timetable_roster_checkpoint")
                .fetch_one(&pool)
                .await?,
            9
        );
        sqlx::query("INSERT INTO timetable_roster_rows VALUES(1,1,2,2026,7,4,'ENROLLED')")
            .execute(&pool)
            .await?;
        server.reset().await;
        mount_page(&server, &url, 9, ResponseTemplate::new(403)).await;
        assert_eq!(
            step(&pool, &feed).await?,
            Step::Denied(StatusCode::FORBIDDEN)
        );
        assert_eq!(count(&pool).await?, 0);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM timetable_roster_rows")
                .fetch_one(&pool)
                .await?,
            0
        );
        Ok(())
    }
    /// 코어를 재확인하지 못하면 스냅샷 자체가 남아 있어도 로컬 열람 기한에서 닫힌다.
    #[sqlx::test(migrations = "./examples/timetable_migrations")]
    async fn local_reads_require_recent_verification(pool: PgPool) -> Result<()> {
        sqlx::query("UPDATE timetable_roster_checkpoint SET snapshot_id=$1,snapshot_expires_at=now()+interval '4 minutes',verified_until=now()-interval '1 second',published=true")
            .bind(Uuid::new_v4()).execute(&pool).await?;
        sqlx::query("INSERT INTO timetable_roster_rows VALUES(1,1,2,2026,7,4,'ENROLLED')")
            .execute(&pool)
            .await?;
        assert_eq!(count(&pool).await?, 0);
        sqlx::query(
            "UPDATE timetable_roster_checkpoint SET verified_until=now()+interval '90 seconds'",
        )
        .execute(&pool)
        .await?;
        assert_eq!(count(&pool).await?, 1);
        Ok(())
    }
}
