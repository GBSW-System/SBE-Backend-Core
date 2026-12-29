//! 그룹의 생성·구성원 교체·공유에는 교사용 조회 권한보다 높은 학사 관리 권한이 필요하다.
use super::*;
use directory_grant::Target;

struct Admin<'a> {
    tx: Tx<'a>,
    actor: i64,
    rid: Uuid,
}

impl<'a> Admin<'a> {
    async fn begin(
        api: &'a SchoolBridge,
        metadata: &tonic::metadata::MetadataMap,
    ) -> Result<Self, Status> {
        let hash = bearer_hash(metadata)?;
        let mut tx = api.begin().await?;
        let actor = require_global(&mut tx, &hash, "core.academics.manage").await?;
        Ok(Self {
            tx,
            actor,
            rid: telemetry::request_id(metadata),
        })
    }

    /// 교체 요청의 대상은 활성 계정이어야 하며 이력에는 정렬된 전체 집합을 보존한다.
    async fn replace(
        &mut self,
        id: i64,
        revision: i64,
        member_ids: Vec<i64>,
    ) -> Result<(), Status> {
        let members = ids(member_ids, 5000)?;
        let eligible: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM users WHERE id=ANY($1) AND status='ACTIVE' ORDER BY id FOR SHARE",
        )
        .bind(&members)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if members != eligible {
            return Err(invalid());
        }
        sqlx::query(
            "DELETE FROM directory_custom_members WHERE group_id=$1 AND NOT user_id=ANY($2)",
        )
        .bind(id)
        .bind(&members)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        sqlx::query("INSERT INTO directory_custom_members(group_id,user_id) SELECT $1,unnest($2::bigint[]) ON CONFLICT DO NOTHING")
            .bind(id).bind(&members).execute(&mut *self.tx).await.map_err(db_error)?;
        sqlx::query("INSERT INTO directory_custom_history(group_id,revision,actor_id,member_ids) VALUES($1,$2,$3,$4)")
            .bind(id).bind(revision).bind(self.actor).bind(members).execute(&mut *self.tx).await.map_err(db_error)?;
        Ok(())
    }

    async fn finish(
        mut self,
        id: i64,
        action: &str,
        data: serde_json::Value,
    ) -> Reply<DirectoryGroup> {
        let row = sqlx::query_as(
            "SELECT group_id,kind,name,revision FROM directory_catalog WHERE group_id=$1",
        )
        .bind(id)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
        sqlx::query("INSERT INTO audit_logs(request_id,actor_type,actor_user_id,event_type,action,resource_type,resource_id,result,data)
            VALUES($1,'USER',$2,'ADMINISTRATIVE',$3,'directory_group',$4,'SUCCESS',$5)")
            .bind(self.rid.to_string()).bind(self.actor).bind(action).bind(id.to_string()).bind(data)
            .execute(&mut *self.tx).await.map_err(db_error)?;
        self.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(group(row)))
    }
}

pub(in crate::school_bridge) async fn resolve_directory_group(
    api: &SchoolBridge,
    request: Request<DirectorySource>,
) -> Reply<DirectoryGroup> {
    let mut admin = Admin::begin(api, request.metadata()).await?;
    let r = request.into_inner();
    if !matches!(r.kind.as_str(), "CLASS" | "CLUB" | "DEPARTMENT") || r.source_id <= 0 {
        return Err(invalid());
    }
    let row = sqlx::query_as(
        "SELECT group_id,kind,name,revision FROM directory_catalog WHERE kind=$1 AND source_id=$2",
    )
    .bind(r.kind)
    .bind(r.source_id)
    .fetch_optional(&mut *admin.tx)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;
    admin.tx.commit().await.map_err(db_error)?;
    Ok(Response::new(group(row)))
}

pub(in crate::school_bridge) async fn create_directory_group(
    api: &SchoolBridge,
    request: Request<NewDirectoryGroup>,
) -> Reply<DirectoryGroup> {
    let mut admin = Admin::begin(api, request.metadata()).await?;
    let r = request.into_inner();
    let name = search_query(&r.name)?;
    if name.is_empty() {
        return Err(invalid());
    }
    let id =
        sqlx::query_scalar("INSERT INTO directory_groups(custom_name) VALUES($1) RETURNING id")
            .bind(name)
            .fetch_one(&mut *admin.tx)
            .await
            .map_err(db_error)?;
    admin.replace(id, 1, r.user_ids).await?;
    admin
        .finish(
            id,
            "directory.group_created",
            serde_json::json!({"revision":1}),
        )
        .await
}

pub(in crate::school_bridge) async fn replace_directory_members(
    api: &SchoolBridge,
    request: Request<DirectoryMembership>,
) -> Reply<DirectoryGroup> {
    let mut admin = Admin::begin(api, request.metadata()).await?;
    let r = request.into_inner();
    if r.group_id <= 0 || r.expected_revision <= 0 {
        return Err(invalid());
    }
    let revision: i64 = sqlx::query_scalar(
        "UPDATE directory_groups SET revision=revision+1
         WHERE id=$1 AND custom_name IS NOT NULL AND revision=$2 RETURNING revision",
    )
    .bind(r.group_id)
    .bind(r.expected_revision)
    .fetch_optional(&mut *admin.tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Status::aborted("사용자 지정 그룹과 현재 버전을 확인하세요."))?;
    admin.replace(r.group_id, revision, r.user_ids).await?;
    admin
        .finish(
            r.group_id,
            "directory.members_replaced",
            serde_json::json!({"revision":revision}),
        )
        .await
}

pub(in crate::school_bridge) async fn set_directory_grant(
    api: &SchoolBridge,
    request: Request<DirectoryGrant>,
) -> Reply<DirectoryGroup> {
    let mut admin = Admin::begin(api, request.metadata()).await?;
    let r = request.into_inner();
    if r.group_id <= 0 {
        return Err(invalid());
    }
    let expires_at = r
        .expires_at_unix_seconds
        .map(OffsetDateTime::from_unix_timestamp)
        .transpose()
        .map_err(|_| invalid())?;
    if expires_at.is_some_and(|at| !r.granted || at <= OffsetDateTime::now_utc()) {
        return Err(invalid());
    }
    let db = &mut *admin.tx;
    let is_class: bool = sqlx::query_scalar(
        "SELECT class_id IS NOT NULL FROM directory_groups WHERE id=$1 FOR NO KEY UPDATE",
    )
    .bind(r.group_id)
    .fetch_optional(&mut *db)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;
    let (kind, target) = match r.target.ok_or_else(invalid)? {
        Target::TeacherId(teacher) if teacher > 0 => {
            let written=sqlx::query("INSERT INTO directory_teacher_grants(group_id,teacher_id,granted,expires_at)
              SELECT $1,t.user_id,$3,$4 FROM teacher_profiles t JOIN users u ON u.id=t.user_id
              WHERE t.user_id=$2 AND (NOT $3 OR (u.account_type='TEACHER' AND u.status='ACTIVE'))
              ON CONFLICT(teacher_id,group_id) DO UPDATE SET granted=excluded.granted,expires_at=excluded.expires_at")
              .bind(r.group_id).bind(teacher).bind(r.granted).bind(expires_at).execute(db).await.map_err(db_error)?;
            if written.rows_affected() == 0 {
                return Err(missing());
            }
            ("teacher", teacher)
        }
        Target::ServiceId(service) if service > 0 && !is_class => {
            if r.granted {
                let written = sqlx::query(
                    "INSERT INTO directory_service_grants(group_id,service_id,expires_at)
                    SELECT $1,id,$3 FROM services WHERE id=$2 AND status='ACTIVE'
                    ON CONFLICT(service_id,group_id) DO UPDATE SET expires_at=excluded.expires_at",
                )
                .bind(r.group_id)
                .bind(service)
                .bind(expires_at)
                .execute(db)
                .await
                .map_err(db_error)?;
                if written.rows_affected() == 0 {
                    return Err(missing());
                }
            } else {
                sqlx::query(
                    "DELETE FROM directory_service_grants WHERE group_id=$1 AND service_id=$2",
                )
                .bind(r.group_id)
                .bind(service)
                .execute(db)
                .await
                .map_err(db_error)?;
            }
            ("service", service)
        }
        _ => return Err(invalid()),
    };
    admin.finish(r.group_id, if r.granted {"directory.shared"} else {"directory.revoked"},
        serde_json::json!({"kind":kind,"targetId":target,"expiresAtUnixSeconds":r.expires_at_unix_seconds})).await
}
