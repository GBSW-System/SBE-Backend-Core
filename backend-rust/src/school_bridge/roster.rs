//! 서비스별 학급 열람 범위를 버전으로 관리하고 기준 명단과 이후 변경 내역을 나누어 조회한다.

use super::*;

/// 서비스의 학급 승인 버전을 읽는다. 승인 수정 시에는 행을 배타적으로 잠그고 조회 시에는 공유 잠금을 사용한다.
pub(super) async fn grant_revision(
    db: &mut PgConnection,
    id: i64,
    write: bool,
) -> Result<i64, Status> {
    let sql = if write {
        "SELECT roster_scope_revision FROM services WHERE id=$1 FOR UPDATE"
    } else {
        "SELECT roster_scope_revision FROM services WHERE id=$1 FOR SHARE"
    };
    sqlx::query_scalar(sql)
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::not_found("서비스를 찾을 수 없습니다."))
}
/// 예상 버전이 맞을 때 학급 승인을 갱신한다. 승인 목록이 실제로 달라지면 기존 스냅샷을 폐기하고 버전을 올린다.
pub(super) async fn edit_scope(db: &mut PgConnection, r: &RosterScope) -> Result<i64, Status> {
    let expected = r
        .expected_revision
        .filter(|v| *v >= 0)
        .ok_or_else(|| Status::invalid_argument("expectedRevision이 필요합니다."))?;
    let v = grant_revision(db, r.service_id, true).await?;
    if v != expected {
        return Err(Status::aborted("학급 승인 범위가 변경됐습니다."));
    }
    let exists =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM school_classes WHERE id=$1)")
            .bind(r.class_id)
            .fetch_one(&mut *db)
            .await
            .map_err(db_error)?;
    if !exists {
        return Err(Status::not_found("학급을 찾을 수 없습니다."));
    }
    let sql = if r.granted {
        "INSERT INTO service_roster_scopes VALUES($1,$2) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM service_roster_scopes WHERE service_id=$1 AND class_id=$2"
    };
    let changed = sqlx::query(sql)
        .bind(r.service_id)
        .bind(r.class_id)
        .execute(&mut *db)
        .await
        .map_err(db_error)?
        .rows_affected();
    if changed == 0 {
        return Ok(v);
    }
    sqlx::query("DELETE FROM roster_snapshots WHERE service_id=$1")
        .bind(r.service_id)
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
    sqlx::query_scalar("UPDATE services SET roster_scope_revision=roster_scope_revision+1 WHERE id=$1 RETURNING roster_scope_revision")
        .bind(r.service_id).fetch_one(db).await.map_err(db_error)
}

/// 승인된 학급에 재학 중인 학생을 기준 시점에 고정하고, 새 변경 내역을 읽을 커서를 함께 발급한다.
/// 서비스와 변경 커서가 같고 유효 기간이 충분한 스냅샷은 다시 사용한다.
pub(super) async fn start(db: &mut PgConnection, service: i64) -> Result<(Snapshot, bool), Status> {
    let approved: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM service_roster_scopes WHERE service_id=$1)")
            .bind(service)
            .fetch_one(&mut *db)
            .await
            .map_err(db_error)?;
    if !approved {
        return Err(Status::permission_denied("승인된 학급이 없습니다."));
    }
    // 같은 서비스의 중복 요청은 같은 시점에 같은 스냅샷을 받는다.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('roster_snapshot:'||$1::bigint::text,0))",
    )
    .bind(service)
    .execute(&mut *db)
    .await
    .map_err(db_error)?;
    // 학적 변경 트랜잭션이 끝날 때까지 공유 잠금이 대기하므로 기준 명단과 변경 내역 사이에 공백이 생기지 않는다.
    let watermark = sqlx::query_scalar::<_, i64>(
        "SELECT cursor_value FROM roster_stream_clock WHERE singleton FOR SHARE",
    )
    .fetch_one(&mut *db)
    .await
    .map_err(db_error)?;
    let existing:Option<(Uuid,OffsetDateTime)>=sqlx::query_as("SELECT h.id,h.expires_at FROM roster_snapshots h WHERE h.service_id=$1 AND NOT EXISTS(
 SELECT FROM roster_changes c JOIN academic_years y ON y.year=c.academic_year WHERE c.cursor_value>h.watermark AND c.cursor_value<=$2
 AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date
 AND EXISTS(SELECT FROM service_roster_scopes s WHERE s.service_id=$1 AND (s.class_id=c.previous_class OR (s.class_id=c.class_id AND c.status='ENROLLED')))) AND expires_at>statement_timestamp()+interval '1 minute' ORDER BY expires_at DESC LIMIT 1")
        .bind(service).bind(watermark).fetch_optional(&mut *db).await.map_err(db_error)?;
    let created = existing.is_none();
    let (id, expires) = if let Some(snapshot) = existing {
        snapshot
    } else {
        // 오래된 커서는 404로 새 스냅샷을 요청할 수 있다. 재설치가 반복돼도 복구를 막지 않는다.
        sqlx::query("DELETE FROM roster_snapshots WHERE id IN (SELECT id FROM roster_snapshots WHERE service_id=$1 ORDER BY expires_at DESC,id OFFSET 15)")
            .bind(service).execute(&mut *db).await.map_err(db_error)?;
        let id = Uuid::new_v4();
        let expires=sqlx::query_scalar("INSERT INTO roster_snapshots(id,service_id,scope_revision,watermark) SELECT $1,id,roster_scope_revision,$3 FROM services WHERE id=$2 RETURNING expires_at")
            .bind(id).bind(service).bind(watermark).fetch_one(&mut *db).await.map_err(db_error)?;
        sqlx::query("INSERT INTO roster_snapshot_rows SELECT $1,e.id,e.placement_revision,e.student_id,e.academic_year,e.class_id,e.student_number,e.status::text
            FROM enrollments e JOIN academic_years y ON y.year=e.academic_year AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date JOIN service_roster_scopes s ON s.class_id=e.class_id WHERE s.service_id=$2 AND e.status='ENROLLED'")
            .bind(id).bind(service).execute(db).await.map_err(db_error)?;
        (id, expires)
    };
    Ok((
        Snapshot {
            snapshot_id: id.to_string(),
            change_cursor: 1,
            expires_at: expires
                .format(&time::format_description::well_known::Rfc3339)
                .map_err(|_| Status::internal("만료 시간 형식 오류"))?,
        },
        created,
    ))
}

/// DB에서 읽은 명단 한 행이다. 조회 범위를 벗어난 학적은 개인 정보 필드가 비어 있는 제거 항목으로 전달된다.
#[derive(sqlx::FromRow)]
struct Row {
    #[sqlx(default)]
    private_cursor: Option<i64>,
    cursor_value: i64,
    enrollment_id: i64,
    revision: i64,
    student_id: Option<i64>,
    academic_year: Option<i32>,
    class_id: Option<i64>,
    student_number: Option<i32>,
    status: Option<String>,
    visible: bool,
}
/// 커서가 0 이상이고 페이지 크기가 1~100인지 확인해 SQL 조회에 사용할 정수 크기로 변환한다.
fn limit(after: i64, limit: i32) -> Result<i64, Status> {
    if after < 0 || !(1..=100).contains(&limit) {
        return Err(Status::invalid_argument(
            "커서 또는 페이지 크기가 잘못됐습니다.",
        ));
    }
    Ok(i64::from(limit))
}
/// 한 행을 더 읽은 결과에서 다음 페이지 유무를 구하고 `visible`에 따라 갱신 또는 제거 항목을 만든다.
/// 마지막 페이지에서는 조회한 끝 지점까지 커서를 전진시켜 필터링된 항목을 반복해서 읽지 않게 한다.
fn page(mut rows: Vec<Row>, limit: i64, done: i64) -> RosterPage {
    let has_more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next_cursor = if has_more {
        rows.last().unwrap().cursor_value
    } else {
        rows.last().map_or(done, |row| done.max(row.cursor_value))
    };
    let entries = rows
        .into_iter()
        .map(|r| RosterRow {
            enrollment_id: r.enrollment_id,
            revision: r.revision,
            student_id: r.student_id,
            academic_year: r.academic_year,
            class_id: r.class_id,
            student_number: r.student_number,
            status: r.status,
            operation: if r.visible { "UPSERT" } else { "REMOVE" }.into(),
        })
        .collect();
    RosterPage {
        entries,
        next_cursor,
        has_more,
    }
}
/// 서비스 소유, 만료 시각, 학급 승인 버전을 확인한 뒤 스냅샷 행 또는 변경 내역을 반환한다.
/// 스냅샷 목록은 학적 ID를, 변경 내역은 스냅샷 생성 시점부터 현재까지의 변경 커서를 사용한다.
pub(super) async fn read(
    db: &mut PgConnection,
    service: i64,
    r: PageRequest,
    changes: bool,
) -> Result<RosterPage, Status> {
    let n = limit(r.after, r.limit)?;
    let id = Uuid::parse_str(&r.snapshot_id)
        .map_err(|_| Status::invalid_argument("스냅샷 ID가 잘못됐습니다."))?;
    let watermark:i64=sqlx::query_scalar("SELECT h.watermark FROM roster_snapshots h JOIN services s ON s.id=h.service_id AND s.roster_scope_revision=h.scope_revision
        WHERE h.id=$1 AND h.service_id=$2 AND h.expires_at>statement_timestamp() FOR SHARE OF h")
        .bind(id).bind(service).fetch_optional(&mut *db).await.map_err(db_error)?.ok_or_else(||Status::not_found("현재 승인 범위로 새 스냅샷을 발급하세요."))?;
    if !changes {
        let rows=sqlx::query_as("SELECT enrollment_id AS cursor_value,*,true AS visible FROM roster_snapshot_rows WHERE snapshot_id=$1 AND enrollment_id>$2 ORDER BY enrollment_id LIMIT $3")
            .bind(id).bind(r.after).bind(n+1).fetch_all(db).await.map_err(db_error)?;
        return Ok(page(rows, n, r.after));
    }
    if r.after < 1 {
        return Err(Status::invalid_argument(
            "스냅샷 변경 커서가 유효하지 않습니다.",
        ));
    }
    // 공개 커서는 승인된 변경의 순번이다. 다른 서비스의 활동이 있어도 값이 달라지지 않는다.
    let watermark = if r.after == 1 {
        watermark
    } else {
        sqlx::query_scalar(
            "SELECT watermark FROM roster_change_cursors WHERE snapshot_id=$1 AND position=$2",
        )
        .bind(id)
        .bind(r.after)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::invalid_argument("이 스냅샷의 변경 커서가 아닙니다."))?
    };
    let rows: Vec<Row> = sqlx::query_as(include_str!("changes.sql"))
        .bind(service)
        .bind(watermark)
        .bind(r.after)
        .bind(n + 1)
        .fetch_all(&mut *db)
        .await
        .map_err(db_error)?;
    if let Some(last) = rows.iter().take(n as usize).next_back() {
        sqlx::query("INSERT INTO roster_change_cursors(snapshot_id,position,watermark) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
            .bind(id).bind(last.cursor_value).bind(last.private_cursor).execute(db).await.map_err(db_error)?;
    }
    Ok(page(rows, n, r.after))
}
/// 서울 날짜 기준으로 현재 학년도에 속하고 지정한 학급에 재학 중인 학생을 학적 ID 순으로 조회한다.
pub(super) async fn class_page(
    db: &mut PgConnection,
    class: i64,
    after: i64,
    size: i32,
) -> Result<RosterPage, Status> {
    let n = limit(after, size)?;
    let rows=sqlx::query_as("SELECT e.id AS cursor_value,e.id AS enrollment_id,p.revision,e.student_id,e.academic_year,p.class_id,p.student_number,p.status::text,true AS visible
        FROM enrollments e JOIN school_classes c ON c.academic_year=e.academic_year
        JOIN academic_years y ON y.year=e.academic_year AND (now() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date
        JOIN LATERAL (
          SELECT * FROM academic_effective_placements h WHERE h.enrollment_id=e.id AND known_since<=(now() AT TIME ZONE 'Asia/Seoul')::date ORDER BY known_since DESC,slot DESC LIMIT 1
        ) p ON p.class_id=c.id AND p.status='ENROLLED' WHERE c.id=$1 AND e.id>$2 ORDER BY e.id LIMIT $3")
        .bind(class).bind(after).bind(n+1).fetch_all(db).await.map_err(db_error)?;
    Ok(page(rows, n, after))
}
