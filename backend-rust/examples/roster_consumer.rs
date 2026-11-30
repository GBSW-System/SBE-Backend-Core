//! 시간표 서비스 전용 DB에 승인된 학급 명단만 동기화한다.
//! SBE_API_URL, SBE_SERVICE_TOKEN, TIMETABLE_DATABASE_URL을 설정한다.
//! cargo run --example roster_consumer -- --once 는 스냅샷과 변경분의 마지막 페이지까지 처리한다.
#[path = "support/core_url.rs"]
mod core_url;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use reqwest::{Client, Method, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use sqlx::{PgConnection, PgPool};
use std::{env, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    snapshot_id: Uuid,
    change_cursor: i64,
    expires_at: DateTime<Utc>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    entries: Vec<Entry>,
    next_cursor: i64,
    has_more: bool,
}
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
#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Operation {
    Upsert,
    Remove,
}
#[derive(sqlx::FromRow)]
struct Checkpoint {
    snapshot_id: Option<Uuid>,
    page_cursor: i64,
    published: bool,
    expired: bool,
}
enum Remote<T> {
    Ok(T),
    Denied(StatusCode),
    Reset,
}
struct Feed {
    base: Url,
    token: String,
    client: Client,
}
impl Feed {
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
async fn clear(tx: &mut PgConnection) -> Result<()> {
    sqlx::query("DELETE FROM timetable_roster_stage")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM timetable_roster_rows")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE timetable_roster_checkpoint SET snapshot_id=NULL,snapshot_expires_at=NULL,watermark=0,page_cursor=0,published=false WHERE singleton").execute(tx).await?;
    Ok(())
}
#[derive(Debug, PartialEq, Eq)]
enum Step {
    More,
    CaughtUp,
    Reset,
    Denied(StatusCode),
}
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
                apply_entries(&mut tx, !point.published, page.entries).await?;
                if !point.published && !page.has_more {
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

    fn row(id: i64, rev: i64) -> Value {
        json!({"operation":"UPSERT","enrollmentId":id,"revision":rev,"studentId":id+100,"academicYear":2026,
            "classId":7,"studentNumber":4,"status":"ENROLLED"})
    }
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

    fn mock_feed(server: &MockServer) -> Feed {
        Feed {
            base: core_url::core_api_base(&server.uri()).unwrap(),
            token: "fixture".into(),
            client: Client::new(),
        }
    }
    const START: &str = "/api/sbe/service-account/roster/snapshots";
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
    fn page(rows: Vec<Value>, cursor: i64, more: bool) -> ResponseTemplate {
        ResponseTemplate::new(200)
            .set_body_json(json!({"entries":rows,"nextCursor":cursor,"hasMore":more}))
    }
    async fn count(pool: &PgPool) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT count(*) FROM timetable_roster_live")
                .fetch_one(pool)
                .await?,
        )
    }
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
                "expiresAt":Utc::now()+chrono::Duration::hours(1)})),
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
}
