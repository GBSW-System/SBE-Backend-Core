//! 학사 프로필, 학년도·학기·학급 등록과 학생 배정 RPC를 처리한다. 호출자의 세션과 관리 권한은 DB 작업과 같은 트랜잭션에서 확인한다.

use crate::{
    database::Database,
    rpc::academics::{academics_server::Academics as AcademicRpc, *},
    security_support::{bearer_hash, global_actor, require_global},
};
use time::Date;
use sqlx::{Postgres, Transaction};
use tonic::{Request, Response, Status, metadata::MetadataMap};

pub(crate) mod placements;
#[cfg(test)]
mod tests;

const MANAGE: &str = "core.academics.manage";

/// 학생·교사 프로필과 학사 일정을 관리하고 배정 변경을 저장소에 위임하는 gRPC 서비스다.
pub(crate) struct Academics {
    db: Database,
}

/// 식별자 중복, 동시 갱신 충돌, 없는 참조 대상을 각각 다른 gRPC 오류로 변환한다.
fn db_error(error: sqlx::Error) -> Status {
    let code = error.as_database_error().and_then(|e| e.code());
    match code.as_deref() {
        Some("23505") => Status::already_exists("이미 사용 중인 학사 식별자입니다."),
        Some("40001" | "40P01") => Status::aborted("동시에 변경되었습니다. 다시 시도하세요."),
        Some("23503") => Status::failed_precondition("참조하는 학사 데이터가 존재하지 않습니다."),
        _ => {
            crate::telemetry::log_db_error("academics", None, None, &error);
            Status::internal("학사 데이터를 처리할 수 없습니다.")
        }
    }
}

/// 필수 이름이나 식별 문자열의 공백을 제거하고 비어 있지 않은지, 길이와 제어 문자가 허용되는지 검사한다.
fn required_text(value: &str, max: usize) -> Result<&str, Status> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(Status::invalid_argument(
            "문자열 길이 또는 형식이 잘못되었습니다.",
        ));
    }
    Ok(value)
}

/// 연·월·일 10자리 문자열을 달력상의 날짜로 파싱한다. 형식이나 날짜가 맞지 않으면 입력 오류를 돌려준다.
pub(crate) fn date(s: &str) -> Result<Date, Status> {
    if s.len() != 10 {
        return Err(Status::invalid_argument("날짜는 YYYY-MM-DD 형식입니다."));
    }
    Date::parse(s, time::macros::format_description!("[year]-[month]-[day]"))
        .map_err(|_| Status::invalid_argument("잘못된 날짜입니다."))
}

/// 학사 기간의 두 날짜를 읽고 시작일이 종료일보다 앞서는지 확인한다.
fn period(start: &str, end: &str) -> Result<(Date, Date), Status> {
    let (start, end) = (date(start)?, date(end)?);
    if start >= end {
        return Err(Status::invalid_argument("종료일은 시작일 이후여야 합니다."));
    }
    Ok((start, end))
}

// 연도 번호가 다른 두 요청도 기간은 겹칠 수 있으므로 달력 변경 사이에서 잠금을 공유한다.
/// 학년도 달력을 변경하는 트랜잭션끼리 공통 잠금을 잡고 다른 학년도의 기간과 겹치는지 확인한다.
pub(crate) async fn validate_year_period(
    db: &mut sqlx::PgConnection,
    year: i32,
    start: Date,
    end: Date,
) -> Result<(), Status> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('sbe.academic.year-period',0))")
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
    let overlaps:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM academic_years WHERE year<>$1 AND start_date<=$3 AND end_date>=$2)")
        .bind(year).bind(start).bind(end).fetch_one(db).await.map_err(db_error)?;
    if overlaps {
        return Err(Status::failed_precondition(
            "다른 학년도와 기간이 겹칩니다.",
        ));
    }
    Ok(())
}

/// 개인정보 조회의 주체와 대상만 보존한다. 응답 본문이나 자격 증명은 감사 데이터로 받지 않는다.
pub(crate) async fn audit_read(
    db: &mut sqlx::PgConnection,
    rid: uuid::Uuid,
    actor: i64,
    action: &str,
    resource: &str,
    target: i64,
    context: serde_json::Value,
) -> Result<(), Status> {
    sqlx::query("INSERT INTO audit_logs(request_id,actor_type,actor_user_id,event_type,action,resource_type,resource_id,result,data)
        VALUES($1,'USER',$2,'ACCESS',$3,$4,$5,'SUCCESS',$6)")
        .bind(rid.to_string()).bind(actor).bind(action).bind(resource).bind(target.to_string()).bind(context).execute(db).await.map_err(db_error)?;
    Ok(())
}

impl Academics {
    /// 학사업무 RPC에서 같은 연결 풀을 사용하도록 DB 핸들을 보관한다.
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    /// 학사 관리 권한이 있는 세션을 확인하고 변경에 쓸 트랜잭션과 작업자 ID를 돌려준다.
    async fn managed(
        &self,
        metadata: &MetadataMap,
    ) -> Result<(Transaction<'_, Postgres>, i64), Status> {
        let hash = bearer_hash(metadata)?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let actor = require_global(&mut tx, &hash, MANAGE).await?;
        sqlx::query("SELECT set_config('sbe.academic_actor',$1,true)")
            .bind(actor.to_string())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        Ok((tx, actor))
    }

    /// 대상 사용자가 본인이거나 학사 관리 권한이 있을 때 조회용 트랜잭션을 반환한다.
    async fn reader(
        &self,
        metadata: &MetadataMap,
        target: i64,
        action: &str,
    ) -> Result<Transaction<'_, Postgres>, Status> {
        let hash = bearer_hash(metadata)?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let (actor, manager) = global_actor(&mut tx, &hash, MANAGE).await?;
        if actor != target && !manager {
            return Err(Status::permission_denied(
                "본인 또는 학사 관리자만 조회할 수 있습니다.",
            ));
        }
        if actor != target {
            audit_read(
                &mut tx,
                crate::telemetry::request_id(metadata),
                actor,
                action,
                "academic_user",
                target,
                serde_json::json!({}),
            )
            .await?;
        }
        Ok(tx)
    }
}

#[tonic::async_trait]
impl AcademicRpc for Academics {
    /// 학생 또는 교사의 계정과 그 유형에 맞는 프로필을 함께 등록하고 사용자 ID를 반환한다.
    async fn create_user(
        &self,
        request: Request<CreateUserRequest>,
    ) -> Result<Response<AcademicId>, Status> {
        let (mut tx, actor) = self.managed(request.metadata()).await?;
        let data = request.into_inner();
        let name = required_text(&data.name, 100)?;
        let number = required_text(&data.profile_number, 32)?;
        let insert_profile = match data.account_type.as_str() {
            "STUDENT" => "INSERT INTO student_profiles (user_id, student_id) VALUES ($1,$2)",
            "TEACHER" => "INSERT INTO teacher_profiles (user_id, employee_number) VALUES ($1,$2)",
            _ => {
                return Err(Status::invalid_argument(
                    "학생 또는 교사 계정 유형을 지정하세요.",
                ));
            }
        };
        // 학사 프로필만 등록한다. 세션 발급은 기존 인증 경로의 자격 증명이 필요하다.
        let id = sqlx::query_scalar("INSERT INTO users (name, account_type, status) VALUES ($1,$2::users_account_type,'ACTIVE') RETURNING id")
            .bind(name).bind(&data.account_type).fetch_one(&mut *tx).await.map_err(db_error)?;
        sqlx::query(insert_profile)
            .bind(id)
            .bind(number)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        sqlx::query(
            "INSERT INTO user_history (user_id,actor_user_id,event_type) VALUES ($1,$2,'CREATED')",
        )
        .bind(id)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(AcademicId { id }))
    }

    /// 본인 또는 관리자가 지정한 학사 프로필에서 사용자 정보와 해당 유형의 학번·교번을 조회한다.
    async fn get_profile(
        &self,
        request: Request<ProfileRequest>,
    ) -> Result<Response<AcademicProfile>, Status> {
        let id = request.get_ref().user_id;
        let mut tx = self
            .reader(request.metadata(), id, "academic.profile_read")
            .await?;
        let (name, account_type, status, version, profile_number): (
            String,
            String,
            String,
            i64,
            Option<String>,
        ) = sqlx::query_as(
            "SELECT u.name,u.account_type::text,u.status::text,u.version,
                     COALESCE(s.student_id,t.employee_number)
                FROM users u LEFT JOIN student_profiles s ON s.user_id=u.id
                LEFT JOIN teacher_profiles t ON t.user_id=u.id WHERE u.id=$1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::not_found("사용자를 찾을 수 없습니다."))?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(AcademicProfile {
            id,
            name,
            account_type,
            profile_number,
            version,
            status,
        }))
    }

    /// 연도 번호와 기간을 검증한 뒤 다른 학년도와 기간이 겹치지 않도록 등록한다.
    async fn create_year(
        &self,
        request: Request<CreateYearRequest>,
    ) -> Result<Response<AcademicId>, Status> {
        let (mut tx, _) = self.managed(request.metadata()).await?;
        let r = request.into_inner();
        if !(1..=9999).contains(&r.year) {
            return Err(Status::invalid_argument("잘못된 학년도입니다."));
        }
        let (start, end) = period(&r.start_date, &r.end_date)?;
        validate_year_period(&mut tx, r.year, start, end).await?;
        sqlx::query("INSERT INTO academic_years (year,start_date,end_date) VALUES ($1,$2,$3)")
            .bind(r.year)
            .bind(start)
            .bind(end)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(AcademicId {
            id: i64::from(r.year),
        }))
    }

    /// 학년도 행을 잠그고 날짜가 해당 연도에 포함되며 다른 학기와 겹치지 않을 때 학기를 추가한다.
    async fn create_semester(
        &self,
        request: Request<CreateSemesterRequest>,
    ) -> Result<Response<AcademicId>, Status> {
        let (mut tx, _) = self.managed(request.metadata()).await?;
        let r = request.into_inner();
        if !(1..=2).contains(&r.number) {
            return Err(Status::invalid_argument("학기는 1 또는 2입니다."));
        }
        let (start, end) = period(&r.start_date, &r.end_date)?;
        // 학년도 행을 잠가 같은 시점에 등록한 두 학기의 날짜가 겹치지 않게 한다.
        let (year_start, year_end): (Date, Date) = sqlx::query_as(
            "SELECT start_date,end_date FROM academic_years WHERE year=$1 FOR UPDATE",
        )
        .bind(r.year)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::not_found("학년도를 찾을 수 없습니다."))?;
        if start < year_start || end > year_end {
            return Err(Status::invalid_argument("학기 기간이 학년도를 벗어납니다."));
        }
        let conflicts: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM semesters WHERE academic_year=$1 AND
                  (semester_number=$2 OR (semester_number<$2 AND end_date >= $3)
                   OR (semester_number>$2 AND start_date <= $4)))",
        )
        .bind(r.year)
        .bind(r.number as i16)
        .bind(start)
        .bind(end)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if conflicts {
            return Err(Status::already_exists(
                "기존 학기의 기간 또는 순서와 충돌합니다.",
            ));
        }
        let id = sqlx::query_scalar("INSERT INTO semesters (academic_year,semester_number,start_date,end_date) VALUES ($1,$2,$3,$4) RETURNING id")
            .bind(r.year).bind(r.number as i16).bind(start).bind(end).fetch_one(&mut *tx).await.map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(AcademicId { id }))
    }

    /// 학년·반 번호를 검증하고 담임이 지정됐다면 활성 교사인지 확인한 뒤 학급을 생성한다.
    async fn create_class(
        &self,
        request: Request<CreateClassRequest>,
    ) -> Result<Response<AcademicId>, Status> {
        let (mut tx, _) = self.managed(request.metadata()).await?;
        let r = request.into_inner();
        if !(1..=3).contains(&r.grade) || !(1..=65535).contains(&r.number) {
            return Err(Status::invalid_argument(
                "학년 또는 반 번호 범위가 잘못되었습니다.",
            ));
        }
        let name = r
            .name
            .as_deref()
            .map(|s| required_text(s, 100))
            .transpose()?;
        if let Some(teacher) = r.homeroom_teacher_id {
            sqlx::query("SELECT t.user_id FROM teacher_profiles t JOIN users u ON u.id=t.user_id
                         WHERE u.id=$1 AND u.status='ACTIVE' AND u.account_type='TEACHER' FOR SHARE OF u,t")
                .bind(teacher).fetch_optional(&mut *tx).await.map_err(db_error)?
                .ok_or_else(|| Status::failed_precondition("활성 교사만 담임으로 지정할 수 있습니다."))?;
        }
        let id = sqlx::query_scalar("INSERT INTO school_classes (academic_year,grade,class_number,name,homeroom_teacher_id) VALUES ($1,$2,$3,$4,$5) RETURNING id")
            .bind(r.year).bind(r.grade as i16).bind(r.number).bind(name).bind(r.homeroom_teacher_id)
            .fetch_one(&mut *tx).await.map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(AcademicId { id }))
    }

    /// 학사 관리자의 트랜잭션에서 학생을 학급에 배정하고 커밋된 재학 ID와 리비전을 반환한다.
    async fn set_placement(
        &self,
        request: Request<SetPlacementRequest>,
    ) -> Result<Response<PlacementResult>, Status> {
        let (mut tx, actor) = self.managed(request.metadata()).await?;
        let result = placements::place(&mut tx, actor, request.into_inner()).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }

    /// 학생의 재학 상태를 갱신한다. 학급 이동과 동일한 리비전으로 동시 변경을 검사한다.
    async fn set_enrollment_status(
        &self,
        request: Request<SetEnrollmentStatusRequest>,
    ) -> Result<Response<PlacementResult>, Status> {
        let (mut tx, actor) = self.managed(request.metadata()).await?;
        let result = placements::change_status(&mut tx, actor, request.into_inner()).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }

    /// 본인 또는 관리자가 지정한 학생의 학년도별 배정 이력을 커서로 나누어 반환한다.
    async fn list_placements(
        &self,
        request: Request<ListPlacementsRequest>,
    ) -> Result<Response<PlacementPage>, Status> {
        let mut tx = self
            .reader(
                request.metadata(),
                request.get_ref().student_id,
                "academic.history_read",
            )
            .await?;
        let result = placements::page(&mut tx, request.into_inner()).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
}
