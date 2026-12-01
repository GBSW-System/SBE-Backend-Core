//! 학사 관리 RPC의 진입점. 세션과 관리 권한을 확인한 트랜잭션을 학적·명단·동아리 처리에 전달한다.

use crate::{
    database::Database,
    rpc::school::{academic_directory_server::AcademicDirectory as DirectoryService, *},
    security_support::{bearer_hash, global_actor},
};
use time::Date;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use tonic::{Request, Response, Status, metadata::MetadataMap};

mod batches;
mod catalog;
mod clubs;
mod placement;
#[cfg(test)]
mod tests;

/// 학사 기준 정보와 날짜별 학적을 조회하고, 관리자가 승인한 변경을 DB에 반영하는 gRPC 핸들러다.
pub(crate) struct AcademicDirectory {
    db: Database,
}
/// 학사 RPC의 JSON 문서를 담은 응답 또는 호출자에게 전달할 gRPC 오류다.
type Doc = Result<Response<SchoolDocument>, Status>;
/// 세션 사용자의 ID와 학사 관리 권한 보유 여부다. 두 번째 값으로 본인·담임·관리자의 조회 범위를 결정한다.
type Actor = (i64, bool);
const MANAGE: &str = "core.academics.manage";

/// 중복 키, 참조·기간 충돌, 잘못된 값, 동시 변경을 구분해 gRPC 상태로 바꾼다. 예상하지 못한 DB 오류는 서버에 기록한다.
fn error(e: sqlx::Error) -> Status {
    match e.as_database_error().and_then(|d| d.code()).as_deref() {
        Some("23505") => Status::already_exists("이미 사용 중인 값입니다."),
        Some("23503" | "23P01") => {
            Status::failed_precondition("학사 데이터 참조 또는 기간이 충돌합니다.")
        }
        Some("23514" | "22001" | "22P02" | "22007" | "22008" | "22003") => invalid(),
        Some("40001" | "40P01") => Status::aborted("동시에 변경되었습니다. 다시 조회하세요."),
        _ => {
            crate::telemetry::log_db_error("academic.directory", None, None, &e);
            Status::internal("학사 데이터 처리 실패")
        }
    }
}
/// 학사 요청의 필드 형식이나 범위가 맞지 않을 때 반환할 입력 오류를 만든다.
fn invalid() -> Status {
    Status::invalid_argument("입력값을 확인하세요.")
}
/// 지정한 식별자와 조건에 맞는 학사 자료가 없다는 조회 오류를 만든다.
fn missing() -> Status {
    Status::not_found("학사 데이터를 찾을 수 없습니다.")
}
/// 세션은 유효하지만 요청한 학사 자료에 접근할 수 없다는 오류를 만든다.
fn denied() -> Status {
    Status::permission_denied("이 데이터에 접근할 권한이 없습니다.")
}
/// 클라이언트가 보낸 리비전이 현재 데이터와 다를 때 재조회를 요청하는 오류를 만든다.
fn conflict() -> Status {
    Status::aborted("리비전이 변경되었습니다.")
}
/// Protobuf 문자열 필드의 JSON을 작업별 Rust 타입으로 읽고, 역직렬화 오류를 잘못된 입력으로 돌려준다.
fn input<T: DeserializeOwned>(s: &str) -> Result<T, Status> {
    serde_json::from_str(s).map_err(|_| invalid())
}
/// DB 식별자가 양수인지 확인하고, 유효하면 입력값을 그대로 돌려준다.
fn positive(id: i64) -> Result<i64, Status> {
    if id > 0 { Ok(id) } else { Err(invalid()) }
}
/// 학사 RPC에서 공통으로 사용하는 연·월·일 형식으로 날짜를 읽는다.
fn parse_date(s: &str) -> Result<Date, Status> {
    crate::academics::date(s)
}
/// 조회 결과의 51번째 행으로 다음 페이지 유무를 판단하고, 반환한 마지막 행의 식별자를 다음 커서에 넣는다.
fn page(mut items: Vec<Value>, key: &str) -> Value {
    let next = if items.len() > 50 {
        items.pop();
        items.last().and_then(|v| v[key].as_i64())
    } else {
        None
    };
    json!({"items":items,"nextAfterId":next})
}
/// 변경을 커밋한 뒤 결과 JSON을 학사 문서 응답에 담는다. 커밋 오류는 성공 응답 대신 호출자에게 전달한다.
async fn finish(tx: Transaction<'_, Postgres>, value: Value) -> Doc {
    tx.commit().await.map_err(error)?;
    Ok(Response::new(SchoolDocument {
        json: value.to_string(),
    }))
}
impl AcademicDirectory {
    /// 학사 디렉터리에서 사용할 공유 DB 풀을 연결한다.
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }
    /// 헤더에서 세션을 확인하고 같은 트랜잭션에서 사용자 ID와 학사 관리 권한을 조회한다.
    async fn actor(
        &self,
        meta: &MetadataMap,
    ) -> Result<(Transaction<'_, Postgres>, Actor), Status> {
        let hash = bearer_hash(meta)?;
        let mut tx = self.db.pool().begin().await.map_err(error)?;
        let actor = global_actor(&mut tx, &hash, MANAGE).await?;
        Ok((tx, actor))
    }
    /// 학사 관리 권한을 요구하고 현재 트랜잭션에 작업자 ID를 설정해 이력 트리거가 변경 주체를 기록할 수 있게 한다.
    async fn manager(
        &self,
        meta: &MetadataMap,
    ) -> Result<(Transaction<'_, Postgres>, i64), Status> {
        let (mut tx, (actor, manager)) = self.actor(meta).await?;
        if !manager {
            return Err(denied());
        }
        sqlx::query("SELECT set_config('sbe.academic_actor',$1,true)")
            .bind(actor.to_string())
            .execute(&mut *tx)
            .await
            .map_err(error)?;
        Ok((tx, actor))
    }
}

#[tonic::async_trait]
impl DirectoryService for AcademicDirectory {
    /// 기준일의 학적을 본인 또는 학사 관리자에게 반환한다. 학생 ID를 생략하면 세션 사용자가 대상이다.
    async fn get_placement(&self, r: Request<DirectoryPlacementRequest>) -> Doc {
        let (mut tx, actor) = self.actor(r.metadata()).await?;
        let rid = crate::telemetry::request_id(r.metadata());
        let target = r.get_ref().student_id.unwrap_or(actor.0);
        let v = placement::get(&mut tx, actor, r.into_inner()).await?;
        if target != actor.0 {
            crate::academics::audit_read(
                &mut tx,
                rid,
                actor.0,
                "academic.placement_read",
                "academic_user",
                target,
                json!({}),
            )
            .await?;
        }
        finish(tx, v).await
    }
    /// 학급과 기준일을 기준으로 재학 중인 학생 명단을 조회한다. 처리 함수가 담임 또는 관리자인지 확인한다.
    async fn get_roster(&self, r: Request<DirectoryRosterRequest>) -> Doc {
        let (mut tx, actor) = self.actor(r.metadata()).await?;
        let rid = crate::telemetry::request_id(r.metadata());
        let class = r.get_ref().class_id;
        let v = placement::roster(&mut tx, actor, r.into_inner()).await?;
        crate::academics::audit_read(
            &mut tx,
            rid,
            actor.0,
            "academic.roster_read",
            "school_class",
            class,
            json!({"date":v["date"]}),
        )
        .await?;
        finish(tx, v).await
    }
    /// 인증된 세션으로 학사 기준 정보의 단건·목록 또는 현재 기간을 조회한다.
    async fn read_catalog(&self, r: Request<SchoolCatalogRead>) -> Doc {
        let (mut tx, _) = self.actor(r.metadata()).await?;
        let v = catalog::read(&mut tx, r.into_inner()).await?;
        finish(tx, v).await
    }
    /// 학사 관리자가 입력한 연도·학기·학급·조직 정보를 검증한 뒤 저장 결과를 반환한다.
    async fn save_catalog(&self, r: Request<SchoolCatalogWrite>) -> Doc {
        let (mut tx, _) = self.manager(r.metadata()).await?;
        let v = catalog::save(&mut tx, r.into_inner()).await?;
        finish(tx, v).await
    }
    /// 세션 사용자의 신원·관리 권한과 요청한 동아리를 함께 넘겨 신청, 승인, 탈퇴 또는 조회를 처리한다.
    async fn club_membership(&self, r: Request<ClubMembershipRequest>) -> Doc {
        let (mut tx, actor) = self.actor(r.metadata()).await?;
        let rid = crate::telemetry::request_id(r.metadata());
        let r = r.into_inner();
        let (club, year, target) = (r.club_id, r.year, r.user_id.unwrap_or(actor.0));
        let action = match MembershipAction::try_from(r.action) {
            Ok(MembershipAction::History) if target != actor.0 => Some("club.history_read"),
            Ok(MembershipAction::Members) => Some("club.members_read"),
            Ok(MembershipAction::Applications) => Some("club.applications_read"),
            _ => None,
        };
        let v = clubs::membership(&mut tx, actor, r).await?;
        if let Some(action) = action {
            let mut context = json!({"academicYear":year});
            if action == "club.history_read" {
                context["userId"] = json!(target);
            }
            crate::academics::audit_read(
                &mut tx,
                rid,
                actor.0,
                action,
                "school_club",
                club,
                context,
            )
            .await?;
        }
        finish(tx, v).await
    }
    /// 학사 관리자가 지정한 재학 기록의 과거 배정을 정정하고 새 리비전을 돌려준다.
    async fn correct_placement(&self, r: Request<PlacementCorrectionRequest>) -> Doc {
        let (mut tx, actor) = self.manager(r.metadata()).await?;
        let r = r.into_inner();
        let v = placement::correct(
            &mut tx,
            actor,
            positive(r.enrollment_id)?,
            input(&r.fields_json)?,
        )
        .await?;
        finish(tx, v).await
    }
    /// 관리자의 입학·진급 요청을 미리 실행해 볼 수 있도록 입력 JSON을 읽고 미리보기 결과를 돌려준다.
    async fn preview_batch(&self, r: Request<SchoolBatchPreview>) -> Doc {
        let (mut tx, actor) = self.manager(r.metadata()).await?;
        let v = batches::preview(&mut tx, actor, input(&r.into_inner().fields_json)?).await?;
        finish(tx, v).await
    }
    /// 미리보기 UUID를 확인한 뒤 동일 관리자의 승인된 입학·진급 요청을 트랜잭션으로 적용한다.
    async fn apply_batch(&self, r: Request<SchoolBatchApply>) -> Doc {
        let (mut tx, actor) = self.manager(r.metadata()).await?;
        let id = r.into_inner().batch_id.parse().map_err(|_| invalid())?;
        let v = batches::apply(&mut tx, actor, id).await?;
        finish(tx, v).await
    }
}
