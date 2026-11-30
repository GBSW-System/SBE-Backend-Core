use super::*;
use crate::{academics::placements::place, rpc::academics::SetPlacementRequest};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use uuid::Uuid;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Batch {
    kind: Kind,
    year: i32,
    entries: Vec<Entry>,
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Kind {
    Intake,
    Promotion,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    student_id: Option<i64>,
    name: Option<String>,
    profile_number: Option<String>,
    class_id: i64,
    student_number: Option<i32>,
    effective_date: String,
    expected_revision: i64,
    source_revision: Option<i64>,
}
fn clean(s: &Option<String>, limit: usize) -> Result<&str, Status> {
    s.as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.chars().count() <= limit && !v.chars().any(char::is_control))
        .ok_or_else(invalid)
}
async fn execute(
    db: &mut PgConnection,
    actor: i64,
    b: &Batch,
) -> Result<(Vec<Value>, Vec<Value>), Status> {
    if b.entries.is_empty() || b.entries.len() > 100 || !(1..=9999).contains(&b.year) {
        return Err(invalid());
    }
    let year_revision: i64 =
        sqlx::query_scalar("SELECT revision FROM academic_years WHERE year=$1 FOR SHARE")
            .bind(b.year)
            .fetch_optional(&mut *db)
            .await
            .map_err(error)?
            .ok_or_else(missing)?;
    let mut seen = HashSet::new();
    let mut results = vec![Value::Null; b.entries.len()];
    let mut ordered: Vec<_> = b.entries.iter().enumerate().collect();
    ordered.sort_by_key(|(_, entry)| (entry.student_id, entry.profile_number.as_deref()));
    let mut fingerprint = vec![json!(year_revision)];
    for (index, e) in ordered {
        let (grade, class_rev): (i16, i64) = sqlx::query_as(
            "SELECT grade,revision FROM school_classes WHERE id=$1 AND academic_year=$2 FOR SHARE",
        )
        .bind(positive(e.class_id)?)
        .bind(b.year)
        .fetch_optional(&mut *db)
        .await
        .map_err(error)?
        .ok_or_else(missing)?;
        fingerprint.push(json!(class_rev));
        let student = match e.student_id {
            Some(id) if e.name.is_none() && e.profile_number.is_none() => positive(id)?,
            None if b.kind == Kind::Intake && e.expected_revision == 0 => {
                let name = clean(&e.name, 100)?;
                let profile = clean(&e.profile_number, 32)?;
                let id=sqlx::query_scalar("INSERT INTO users(name,account_type,status) VALUES ($1,'STUDENT','ACTIVE') RETURNING id")
                    .bind(name).fetch_one(&mut *db).await.map_err(error)?;
                sqlx::query("INSERT INTO student_profiles(user_id,student_id) VALUES($1,$2)")
                    .bind(id)
                    .bind(profile)
                    .execute(&mut *db)
                    .await
                    .map_err(error)?;
                sqlx::query("INSERT INTO user_history(user_id,actor_user_id,event_type) VALUES($1,$2,'CREATED')")
                    .bind(id).bind(actor).execute(&mut *db).await.map_err(error)?;
                id
            }
            _ => return Err(invalid()),
        };
        if !seen.insert(student) {
            return Err(invalid());
        }
        if b.kind == Kind::Promotion {
            let expected = e.source_revision.filter(|r| *r > 0).ok_or_else(invalid)?;
            let src:Option<(i16,i64,String,i64)>=sqlx::query_as("SELECT c.grade,e.placement_revision,e.status::text,c.revision FROM enrollments e JOIN school_classes c ON c.id=e.class_id WHERE e.student_id=$1 AND e.academic_year=$2 FOR SHARE OF e,c")
                .bind(student).bind(b.year-1).fetch_optional(&mut *db).await.map_err(error)?;
            let (previous, revision, status, source_class_rev) = src.ok_or_else(missing)?;
            if revision != expected {
                return Err(conflict());
            }
            if previous + 1 != grade
                || !matches!(status.as_str(), "ENROLLED" | "COMPLETED")
                || e.expected_revision != 0
            {
                return Err(Status::failed_precondition(
                    "진급 학년 또는 학적 상태가 맞지 않습니다.",
                ));
            }
            fingerprint.push(json!(source_class_rev));
        } else if e.source_revision.is_some() || e.expected_revision != 0 || grade != 1 {
            return Err(invalid());
        }
        let result = place(
            db,
            actor,
            SetPlacementRequest {
                student_id: student,
                year: b.year,
                class_id: e.class_id,
                student_number: e.student_number,
                expected_revision: Some(e.expected_revision),
                effective_date: e.effective_date.clone(),
            },
        )
        .await?;
        results[index] = json!({"studentId":student,"enrollmentId":result.enrollment_id,"revision":result.revision});
    }
    Ok((results, fingerprint))
}
pub(super) async fn preview(db: &mut PgConnection, actor: i64, b: Batch) -> Result<Value, Status> {
    // 만료된 미적용 입력에는 신입생 이름이 있을 수 있어 다음 일괄 작업에서 정리한다.
    sqlx::query("DELETE FROM academic_batch_previews WHERE id IN (SELECT id FROM academic_batch_previews WHERE result IS NULL AND expires_at<=statement_timestamp() LIMIT 100 FOR UPDATE SKIP LOCKED)")
        .execute(&mut *db).await.map_err(error)?;
    sqlx::query("SAVEPOINT academic_preview")
        .execute(&mut *db)
        .await
        .map_err(error)?;
    let (_, fingerprint) = execute(db, actor, &b).await?;
    sqlx::query("ROLLBACK TO SAVEPOINT academic_preview")
        .execute(&mut *db)
        .await
        .map_err(error)?;
    let id = Uuid::new_v4();
    let expires:chrono::DateTime<chrono::Utc>=sqlx::query_scalar("INSERT INTO academic_batch_previews(id,actor_id,entries) VALUES($1,$2,$3) RETURNING expires_at")
        .bind(id).bind(actor).bind(json!({"batch":b,"fingerprint":fingerprint})).fetch_one(db).await.map_err(error)?;
    Ok(json!({"batchId":id,"count":b.entries.len(),"expiresAt":expires,"kind":b.kind}))
}
pub(super) async fn apply(db: &mut PgConnection, actor: i64, id: Uuid) -> Result<Value, Status> {
    let (stored,previous,valid):(Value,Option<Value>,bool)=sqlx::query_as("SELECT entries,result,expires_at>clock_timestamp() FROM academic_batch_previews WHERE id=$1 AND actor_id=$2 FOR UPDATE")
        .bind(id).bind(actor).fetch_optional(&mut *db).await.map_err(error)?.ok_or_else(missing)?;
    if let Some(done) = previous {
        return Ok(done);
    }
    if !valid {
        return Err(Status::failed_precondition(
            "미리보기 유효기간이 끝났습니다.",
        ));
    }
    let batch = serde_json::from_value(stored["batch"].clone())
        .map_err(|_| Status::internal("저장된 미리보기를 읽을 수 없습니다."))?;
    let (rows, fingerprint) = execute(db, actor, &batch).await?;
    if json!(fingerprint) != stored["fingerprint"] {
        return Err(conflict());
    }
    let result = json!({"batchId":id,"items":rows});
    sqlx::query("UPDATE academic_batch_previews SET result=$2,entries='{}'::jsonb WHERE id=$1")
        .bind(id)
        .bind(&result)
        .execute(db)
        .await
        .map_err(error)?;
    Ok(result)
}
