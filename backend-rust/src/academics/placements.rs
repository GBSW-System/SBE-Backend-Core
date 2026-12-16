//! 재학 상태와 학급 이동을 하나의 리비전으로 관리하고 각 변경 시점의 학적과 연동 이벤트를 남긴다.

use super::{date, db_error};
use crate::rpc::academics::{
    ListPlacementsRequest, PlacementPage, PlacementRecord, PlacementResult,
    SetEnrollmentStatusRequest, SetPlacementRequest,
};
use serde_json::json;
use sqlx::PgConnection;
use time::{Date, OffsetDateTime};
use tonic::Status;
use uuid::Uuid;

/// 잠긴 재학 행의 현재 학급·출석 번호·리비전·상태와 직전 효력일이다. 최초 배정이면 이 행이 없다.
#[derive(sqlx::FromRow)]
struct Current {
    id: i64,
    class_id: Option<i64>,
    student_number: Option<i32>,
    revision: i64,
    status: String,
    effective_date: Option<Date>,
}

// 배정·휴학·복학이 같은 리비전을 공유하므로 같은 행과 순서로 잠근다.
/// 활성 학생과 기존 재학 행을 잠그고 호출자가 읽은 리비전과 효력일을 검증한다. 최초 배정의 기준 리비전은 0이다.
async fn current_placement(
    db: &mut PgConnection,
    student: i64,
    year: i32,
    revision: Option<i64>,
    effective: Date,
    closing: bool,
) -> Result<Option<Current>, Status> {
    let expected = revision
        .filter(|v| *v >= 0)
        .ok_or_else(|| Status::invalid_argument("expectedRevision은 0 이상의 정수여야 합니다."))?;
    // 최초 배정에서는 아직 잠글 enrollment가 없다. 학생 행부터 잠가 중복 생성을 막는다.
    sqlx::query(
        "SELECT s.user_id FROM student_profiles s JOIN users u ON u.id=s.user_id
                 WHERE s.user_id=$1 AND u.account_type='STUDENT' AND (u.status='ACTIVE' OR $2)
                 FOR UPDATE OF s FOR SHARE OF u",
    )
    .bind(student)
    .bind(closing)
    .fetch_optional(&mut *db)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Status::not_found("활성 학생을 찾을 수 없습니다."))?;
    let current: Option<Current> = sqlx::query_as(
        "SELECT e.id,e.class_id,e.student_number,e.placement_revision AS revision,e.status::text,
                h.effective_date FROM enrollments e LEFT JOIN LATERAL
                (SELECT p.effective_date FROM academic_effective_placements p WHERE p.enrollment_id=e.id
                 ORDER BY p.slot DESC LIMIT 1) h ON true
         WHERE e.student_id=$1 AND e.academic_year=$2 FOR UPDATE OF e",
    )
    .bind(student)
    .bind(year)
    .fetch_optional(&mut *db)
    .await
    .map_err(db_error)?;
    if current.as_ref().map_or(0, |c| c.revision) != expected {
        return Err(Status::aborted("다른 요청이 먼저 반 배정을 변경했습니다."));
    }
    let bounds: Option<(Date, Date, Date)> = sqlx::query_as(
        "SELECT start_date,end_date,(statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date
         FROM academic_years WHERE year=$1 FOR SHARE",
    )
    .bind(year)
    .fetch_optional(&mut *db)
    .await
    .map_err(db_error)?;
    let (start, end, today) =
        bounds.ok_or_else(|| Status::not_found("학년도를 찾을 수 없습니다."))?;
    if effective < start || effective > end || effective > today {
        return Err(Status::invalid_argument(
            "적용일은 해당 학년도 안의 오늘 또는 과거 날짜여야 합니다.",
        ));
    }
    if current
        .as_ref()
        .and_then(|c| c.effective_date)
        .is_some_and(|last| effective < last)
    {
        return Err(Status::failed_precondition(
            "적용일을 마지막 변경보다 앞당길 수 없습니다.",
        ));
    }
    Ok(current)
}

/// 갱신된 재학 행에서 학급·출석 번호·상태를 복사해 작업자와 효력일이 포함된 리비전 이력을 추가한다.
async fn snapshot(
    db: &mut PgConnection,
    id: i64,
    actor: i64,
    effective: Date,
) -> Result<(), Status> {
    sqlx::query("INSERT INTO enrollment_placement_history
            (enrollment_id,revision,class_id,student_number,status,effective_date,actor_user_id)
         SELECT id,placement_revision,class_id,student_number,status,$2,$3 FROM enrollments WHERE id=$1")
        .bind(id).bind(effective).bind(actor).execute(db).await.map_err(db_error)?;
    Ok(())
}

/// 학년도에 속한 학급을 확인해 최초 재학을 등록하거나 기존 학급·출석 번호를 변경한다. 같은 배정이면 기존 리비전을 반환한다.
pub(crate) async fn place(
    db: &mut PgConnection,
    actor: i64,
    r: SetPlacementRequest,
) -> Result<PlacementResult, Status> {
    if r.student_id <= 0
        || r.class_id <= 0
        || r.student_number.is_some_and(|n| !(1..=65535).contains(&n))
    {
        return Err(Status::invalid_argument(
            "학생 ID, 학급 ID 또는 출석 번호가 잘못되었습니다.",
        ));
    }
    let effective = date(&r.effective_date)?;
    let current = current_placement(
        db,
        r.student_id,
        r.year,
        r.expected_revision,
        effective,
        false,
    )
    .await?;
    sqlx::query("SELECT id FROM school_classes WHERE id=$1 AND academic_year=$2 FOR SHARE")
        .bind(r.class_id)
        .bind(r.year)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::not_found("해당 학년도의 학급을 찾을 수 없습니다."))?;
    let previous_class = current.as_ref().and_then(|c| c.class_id);
    let (id, revision): (i64, i64) = if let Some(c) = current {
        if c.status != "ENROLLED" {
            return Err(Status::failed_precondition(
                "재학 중인 학생만 반을 옮길 수 있습니다.",
            ));
        }
        if c.class_id == Some(r.class_id) && c.student_number == r.student_number {
            return Ok(PlacementResult {
                enrollment_id: c.id,
                revision: c.revision,
            });
        }
        sqlx::query_as("UPDATE enrollments SET class_id=$2,student_number=$3,placement_revision=placement_revision+1
                       WHERE id=$1 RETURNING id,placement_revision")
            .bind(c.id).bind(r.class_id).bind(r.student_number).fetch_one(&mut *db).await.map_err(db_error)?
    } else {
        sqlx::query_as("INSERT INTO enrollments (student_id,academic_year,class_id,student_number,placement_revision,enrolled_at)
                VALUES ($1,$2,$3,$4,1,$5::date::timestamp AT TIME ZONE 'Asia/Seoul')
                RETURNING id,placement_revision")
            .bind(r.student_id).bind(r.year).bind(r.class_id).bind(r.student_number).bind(effective)
            .fetch_one(&mut *db).await.map_err(db_error)?
    };
    snapshot(db, id, actor, effective).await?;
    emit_class_change(
        db,
        id,
        r.student_id,
        r.year,
        previous_class,
        Some(r.class_id),
        revision,
    )
    .await?;
    Ok(PlacementResult {
        enrollment_id: id,
        revision,
    })
}

// 기존 소비자가 처리하는 v1 이벤트에는 새로 배정된 학급만 전달한다.
/// 새 학급이 이전 학급과 다를 때만 같은 트랜잭션의 아웃박스에 학급 변경 이벤트를 추가한다.
pub(crate) async fn emit_class_change(
    db: &mut PgConnection,
    id: i64,
    student: i64,
    year: i32,
    previous: Option<i64>,
    class: Option<i64>,
    revision: i64,
) -> Result<(), Status> {
    if previous != class {
        let payload = json!({"student_id":student,"academic_year":year,"previous_class_id":previous,
            "class_id":class,"revision":revision});
        sqlx::query("INSERT INTO event_outbox (event_id,event_type,event_version,aggregate_type,aggregate_id,payload)
                     VALUES ($1,'academic.student.class_changed',$4,'enrollment',$2,$3)")
            .bind(Uuid::new_v4().to_string()).bind(id.to_string()).bind(payload).bind(if class.is_some() {1_i32} else {2}).execute(db).await.map_err(db_error)?;
    }
    Ok(())
}

/// 기대 리비전에서 휴학·복학·종료 등 허용된 학적 전이를 적용한다. 종료된 학적은 출석 번호를 반납하고 변경 전 정보는 이력에 남는다.
pub(super) async fn change_status(
    db: &mut PgConnection,
    actor: i64,
    r: SetEnrollmentStatusRequest,
) -> Result<PlacementResult, Status> {
    let terminal = match r.status.as_str() {
        "ENROLLED" | "LEAVE_OF_ABSENCE" => false,
        "TRANSFERRED" | "WITHDRAWN" | "COMPLETED" | "GRADUATED" => true,
        _ => return Err(Status::invalid_argument("지원하지 않는 학적 상태입니다.")),
    };
    let effective = date(&r.effective_date)?;
    let c = current_placement(
        db,
        r.student_id,
        r.year,
        r.expected_revision,
        effective,
        terminal,
    )
    .await?
    .ok_or_else(|| Status::not_found("해당 학년도의 학적을 찾을 수 없습니다."))?;
    if c.status == r.status {
        return Ok(PlacementResult {
            enrollment_id: c.id,
            revision: c.revision,
        });
    }
    if !matches!(c.status.as_str(), "ENROLLED" | "LEAVE_OF_ABSENCE") {
        return Err(Status::failed_precondition(
            "종료된 학적의 상태는 변경할 수 없습니다.",
        ));
    }
    // 종료된 학적은 마지막 소속 반을 유지하고 출석 번호를 반납한다. 직전 번호는 이력에 남아 있다.
    let revision=sqlx::query_scalar("UPDATE enrollments SET status=$2::enrollments_status_type,
            ended_at=CASE WHEN $3 THEN GREATEST(enrolled_at,$4::date::timestamp AT TIME ZONE 'Asia/Seoul') END,
            student_number=CASE WHEN $3 THEN NULL ELSE student_number END, placement_revision=placement_revision+1
        WHERE id=$1 RETURNING placement_revision")
        .bind(c.id).bind(&r.status).bind(terminal).bind(effective).fetch_one(&mut *db).await.map_err(db_error)?;
    snapshot(db, c.id, actor, effective).await?;
    let before = c.class_id.filter(|_| c.status == "ENROLLED");
    let after = c.class_id.filter(|_| r.status == "ENROLLED");
    emit_class_change(db, c.id, r.student_id, r.year, before, after, revision).await?;
    Ok(PlacementResult {
        enrollment_id: c.id,
        revision,
    })
}

/// 배정 이력 응답에 쓰는 한 행으로 효력일과 기록 시각, 정정 대상 리비전을 구분한다.
#[derive(sqlx::FromRow)]
struct History {
    corrects_revision: Option<i64>,
    revision: i64,
    class_id: Option<i64>,
    student_number: Option<i32>,
    effective_date: Option<Date>,
    recorded_at: OffsetDateTime,
    status: String,
}

/// 학생과 학년도의 배정 이력을 리비전 역순으로 읽는다. 한 페이지를 초과하면 마지막으로 보낸 리비전을 다음 커서로 사용한다.
pub(super) async fn page(
    db: &mut PgConnection,
    r: ListPlacementsRequest,
) -> Result<PlacementPage, Status> {
    if r.student_id < 1
        || !(1..=9999).contains(&r.year)
        || r.before_revision.is_some_and(|v| v <= 0)
    {
        return Err(Status::invalid_argument(
            "학생 ID, 학년도 또는 이력 커서가 잘못되었습니다.",
        ));
    }
    let history: Vec<History> = sqlx::query_as("SELECT h.corrects_revision,h.revision,h.class_id,h.student_number,h.status::text,h.effective_date,h.recorded_at
        FROM enrollment_placement_history h JOIN enrollments e ON e.id=h.enrollment_id
        WHERE e.student_id=$1 AND e.academic_year=$2 AND ($3::bigint IS NULL OR h.revision<$3)
        ORDER BY h.revision DESC LIMIT 21")
        .bind(r.student_id).bind(r.year).bind(r.before_revision).fetch_all(db).await.map_err(db_error)?;
    let next_before_revision = if history.len() > 20 {
        Some(history[19].revision)
    } else {
        None
    };
    let placements = history
        .into_iter()
        .take(20)
        .map(|row| {
            Ok(PlacementRecord {
                corrects_revision: row.corrects_revision,
                revision: row.revision,
                class_id: row.class_id,
                student_number: row.student_number,
                effective_date: row.effective_date.map(|d| d.to_string()),
                recorded_at: row
                    .recorded_at
                    .format(&time::format_description::well_known::Rfc3339)
                    .map_err(|_| Status::internal("학적 기록 시간 형식 오류"))?,
                status: row.status,
            })
        })
        .collect::<Result<Vec<_>, Status>>()?;
    Ok(PlacementPage {
        placements,
        next_before_revision,
    })
}
