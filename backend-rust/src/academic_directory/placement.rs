//! 특정 날짜의 학급과 명단을 복원하고, 원본 변경 이력을 유지하면서 정정 리비전을 덧붙인다.

use super::*;
use serde::Deserialize;

/// 조회 기준일을 정한다. 생략하면 서울 시간으로 오늘을 쓰고, 미래 날짜는 거부한다.
async fn as_of(db: &mut PgConnection, raw: Option<&str>) -> Result<Date, Status> {
    let today: Date =
        sqlx::query_scalar("SELECT (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date")
            .fetch_one(db)
            .await
            .map_err(error)?;
    let date = raw.map(parse_date).transpose()?.unwrap_or(today);
    if date > today {
        return Err(invalid());
    }
    Ok(date)
}

/// 본인 또는 관리자가 지정한 학생의 기준일 당시 배정과 현재 리비전을 함께 읽는다.
pub(super) async fn get(
    db: &mut PgConnection,
    (actor, manager): Actor,
    r: DirectoryPlacementRequest,
) -> Result<Value, Status> {
    let student = positive(r.student_id.unwrap_or(actor))?;
    // 학생 개인의 학적 전체는 본인과 학사 관리자에게만 제공한다.
    if !manager && actor != student {
        return Err(denied());
    }
    let day = as_of(db, r.date.as_deref()).await?;
    sqlx::query_scalar("SELECT jsonb_build_object('studentId',e.student_id,'year',e.academic_year,'enrollmentId',e.id,
            'classId',h.class_id,'studentNumber',h.student_number,'status',h.status,'effectiveDate',h.effective_date,
            'revision',h.revision,'currentRevision',e.placement_revision)
        FROM enrollments e JOIN academic_years y ON y.year=e.academic_year
        JOIN LATERAL (SELECT * FROM academic_effective_placements p WHERE p.enrollment_id=e.id AND p.known_since<=$2
            ORDER BY p.slot DESC LIMIT 1) h ON true
        WHERE e.student_id=$1 AND $2 BETWEEN y.start_date AND y.end_date ORDER BY y.start_date DESC,e.id DESC LIMIT 1")
        .bind(student).bind(day).fetch_optional(db).await.map_err(error)?.ok_or_else(missing)
}
/// 기준일에 그 학급에 재학 중인 학생을 ID 순서로 반환한다. 일반 세션은 활성 담임 교사일 때만 해당 명단을 읽는다.
pub(super) async fn roster(
    db: &mut PgConnection,
    (actor, manager): Actor,
    r: DirectoryRosterRequest,
) -> Result<Value, Status> {
    positive(r.class_id)?;
    if r.after_student_id < 0 {
        return Err(invalid());
    }
    let day = as_of(db, r.date.as_deref()).await?;
    let class: Option<(i32, Option<i64>)> = sqlx::query_as(
        "SELECT academic_year,homeroom_teacher_id FROM school_classes WHERE id=$1 FOR SHARE",
    )
    .bind(r.class_id)
    .fetch_optional(&mut *db)
    .await
    .map_err(error)?;
    if !manager && !class.as_ref().is_some_and(|(_, t)| *t == Some(actor)) {
        return Err(denied());
    }
    let (year, _) = class.ok_or_else(missing)?;
    if !manager {
        let teacher:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM teacher_profiles t JOIN users u ON u.id=t.user_id WHERE t.user_id=$1 AND u.status='ACTIVE' AND u.account_type='TEACHER')").bind(actor).fetch_one(&mut *db).await.map_err(error)?;
        if !teacher {
            return Err(denied());
        }
    }
    let rows=sqlx::query_scalar("SELECT jsonb_build_object('studentId',e.student_id,'name',CASE WHEN $5 OR (e.status='ENROLLED' AND e.class_id=$2 AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date) THEN u.name END,'studentNumber',h.student_number,'revision',h.revision)
        FROM enrollments e JOIN users u ON u.id=e.student_id JOIN academic_years y ON y.year=e.academic_year
        JOIN LATERAL (SELECT class_id,status,student_number,revision FROM academic_effective_placements p
           WHERE p.enrollment_id=e.id AND p.known_since<=$3 ORDER BY p.slot DESC LIMIT 1) h ON true
        WHERE e.academic_year=$1 AND h.class_id=$2 AND h.status='ENROLLED' AND e.student_id>$4
          AND $3 BETWEEN y.start_date AND y.end_date ORDER BY e.student_id LIMIT 51")
        .bind(year).bind(r.class_id).bind(day).bind(r.after_student_id).bind(manager).fetch_all(db).await.map_err(error)?;
    let mut result = page(rows, "studentId");
    result["date"] = json!(day);
    result["classId"] = json!(r.class_id);
    Ok(result)
}
/// 정정할 과거 리비전, 현재 기대 리비전, 사유와 효력일을 담는다. 학급·출석 번호 필드는 생략과 명시적 null을 구분한다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Correction {
    target_revision: i64,
    expected_revision: i64,
    reason: String,
    effective_date: String,
    #[serde(default, deserialize_with = "present")]
    class_id: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    student_number: Option<Option<i32>>,
}
/// 키가 있으면 안쪽 옵션에 역직렬화해 null과 실제 값을 구분한다. 키가 없을 때는 serde의 기본값이 바깥쪽 None이 된다.
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}
/// 재학 행을 잠그고 기대 리비전, 앞뒤 효력일, 같은 학년도의 학급을 확인한 뒤 새 정정 이력을 남긴다.
/// 최신 배정을 고친 경우에는 현재 학급·출석 번호에도 정정을 반영한다.
pub(super) async fn correct(
    db: &mut PgConnection,
    actor: i64,
    id: i64,
    c: Correction,
) -> Result<Value, Status> {
    let reason = c.reason.trim();
    if c.target_revision < 1
        || c.expected_revision < 1
        || reason.is_empty()
        || reason.chars().count() > 500
        || reason.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    let day = as_of(db, Some(&c.effective_date)).await?;
    let (year, rev, student): (i32, i64, i64) = sqlx::query_as(
        "SELECT academic_year,placement_revision,student_id FROM enrollments WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await
    .map_err(error)?
    .ok_or_else(missing)?;
    if rev != c.expected_revision {
        return Err(conflict());
    }
    let (slot,status,old_class,old_number):(i64,String,Option<i64>,Option<i32>)=sqlx::query_as("SELECT p.slot,p.status::text,p.class_id,p.student_number FROM enrollment_placement_history h
        JOIN academic_effective_placements p ON p.enrollment_id=h.enrollment_id AND p.slot=COALESCE(h.corrects_revision,h.revision)
        WHERE h.enrollment_id=$1 AND h.revision=$2")
        .bind(id).bind(c.target_revision).fetch_optional(&mut *db).await.map_err(error)?.ok_or_else(missing)?;
    let class_id = c.class_id.unwrap_or(old_class);
    let student_number = c.student_number.unwrap_or(old_number);
    if student_number.is_some_and(|n| !(1..=65535).contains(&n))
        || (student_number.is_some() && class_id.is_none())
    {
        return Err(invalid());
    }
    let terminal = !matches!(status.as_str(), "ENROLLED" | "LEAVE_OF_ABSENCE");
    if terminal && student_number.is_some() {
        return Err(invalid());
    }
    let (first, last, valid): (i64, i64, bool) = sqlx::query_as(
        "SELECT min(p.slot),max(p.slot),$3 BETWEEN y.start_date AND y.end_date
         AND COALESCE(max(p.effective_date) FILTER (WHERE p.slot<$2)<=$3,true)
         AND COALESCE(min(p.effective_date) FILTER (WHERE p.slot>$2)>=$3,true)
         FROM academic_effective_placements p JOIN academic_years y ON y.year=$4
         WHERE p.enrollment_id=$1 GROUP BY y.start_date,y.end_date",
    )
    .bind(id)
    .bind(slot)
    .bind(day)
    .bind(year)
    .fetch_one(&mut *db)
    .await
    .map_err(error)?;
    if !valid {
        return Err(Status::failed_precondition(
            "정정일이 학년도 또는 앞뒤 학적 변경일을 벗어납니다.",
        ));
    }
    if let Some(class) = class_id {
        positive(class)?;
        sqlx::query("SELECT id FROM school_classes WHERE id=$1 AND academic_year=$2 FOR SHARE")
            .bind(class)
            .bind(year)
            .fetch_optional(&mut *db)
            .await
            .map_err(error)?
            .ok_or_else(missing)?;
    }
    let new_rev:i64=sqlx::query_scalar("UPDATE enrollments SET placement_revision=placement_revision+1,
        class_id=CASE WHEN $2 THEN $3 ELSE class_id END,student_number=CASE WHEN $2 THEN $4 ELSE student_number END,
        enrolled_at=CASE WHEN $5 THEN $6::date::timestamp AT TIME ZONE 'Asia/Seoul' ELSE enrolled_at END,
        ended_at=CASE WHEN $2 AND $7 THEN $6::date::timestamp AT TIME ZONE 'Asia/Seoul' ELSE ended_at END
        WHERE id=$1 RETURNING placement_revision")
        .bind(id).bind(slot==last).bind(class_id).bind(student_number).bind(slot==first).bind(day).bind(terminal)
        .fetch_one(&mut *db).await.map_err(error)?;
    sqlx::query("INSERT INTO enrollment_placement_history(enrollment_id,revision,class_id,student_number,status,effective_date,actor_user_id,corrects_revision,correction_reason)
        VALUES ($1,$2,$3,$4,$5::enrollments_status_type,$6,$7,$8,$9)")
        .bind(id).bind(new_rev).bind(class_id).bind(student_number).bind(&status).bind(day).bind(actor).bind(slot).bind(reason)
        .execute(&mut *db).await.map_err(error)?;
    if slot == last && status == "ENROLLED" {
        crate::academics::placements::emit_class_change(
            db, id, student, year, old_class, class_id, new_rev,
        )
        .await?;
    }
    Ok(json!({"enrollmentId":id,"revision":new_rev,"correctsRevision":slot}))
}
