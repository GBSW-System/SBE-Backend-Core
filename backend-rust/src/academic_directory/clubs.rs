//! 동아리 가입 신청부터 승인·거절·탈퇴까지의 상태를 회원 목록과 신청 이력에 반영한다.

use super::*;
/// 동아리·학년도·대상 사용자를 확인해 목록을 읽거나 가입 상태를 전환한다.
/// 회원·신청자 목록은 관리자나 해당 지도 교사만 볼 수 있다. 쓰기는 동아리 행을 잠그고 직전 신청과 현재 회원 여부를 함께 확인한다.
pub(super) async fn membership(
    db: &mut PgConnection,
    (actor, manager): Actor,
    r: ClubMembershipRequest,
) -> Result<Value, Status> {
    use MembershipAction::*;
    let action = MembershipAction::try_from(r.action).map_err(|_| invalid())?;
    let club = positive(r.club_id)?;
    let target = positive(r.user_id.unwrap_or(actor))?;
    if !(1..=9999).contains(&r.year) || r.after_id < 0 {
        return Err(invalid());
    }
    // 같은 동아리의 신청/승인/탈퇴가 동시에 들어오더라도 단일 상태 전이를 기록한다.
    let lock = if matches!(action, History | Members | Applications) {
        "SELECT is_active,advisor_id FROM school_clubs WHERE id=$1 FOR SHARE"
    } else {
        "SELECT is_active,advisor_id FROM school_clubs WHERE id=$1 FOR UPDATE"
    };
    let (active, advisor): (bool, Option<i64>) = sqlx::query_as(lock)
        .bind(club)
        .fetch_optional(&mut *db)
        .await
        .map_err(error)?
        .ok_or_else(missing)?;
    let staff=manager||advisor==Some(actor) && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM teacher_profiles t JOIN users u ON u.id=t.user_id WHERE t.user_id=$1 AND u.account_type='TEACHER' AND u.status='ACTIVE')").bind(actor).fetch_one(&mut *db).await.map_err(error)?;
    sqlx::query("SELECT year FROM academic_years WHERE year=$1 FOR SHARE")
        .bind(r.year)
        .fetch_optional(&mut *db)
        .await
        .map_err(error)?
        .ok_or_else(missing)?;
    match action {
        Members | Applications => {
            if !staff {
                return Err(denied());
            }
            let sql = if action == Members {
                "SELECT jsonb_build_object('userId',m.user_id,'name',u.name,'role',m.role,'joinedAt',m.joined_at)
                 FROM school_club_members m JOIN users u ON u.id=m.user_id WHERE m.club_id=$1 AND m.academic_year=$2 AND m.user_id>$3 AND m.left_at IS NULL ORDER BY m.user_id LIMIT 51"
            } else {
                "SELECT jsonb_build_object('userId',a.user_id,'name',u.name,'appliedAt',a.recorded_at)
                 FROM club_application_state a JOIN users u ON u.id=a.user_id
                 WHERE a.club_id=$1 AND a.academic_year=$2 AND a.user_id>$3 AND a.action='APPLY' ORDER BY a.user_id LIMIT 51"
            };
            let rows = sqlx::query_scalar(sql)
                .bind(club)
                .bind(r.year)
                .bind(r.after_id)
                .fetch_all(db)
                .await
                .map_err(error)?;
            return Ok(page(rows, "userId"));
        }
        History => {
            if !staff && target != actor {
                return Err(denied());
            }
            let rows=sqlx::query_scalar("SELECT jsonb_build_object('id',local_revision,'action',action,'recordedAt',recorded_at,
                    'actorKind',CASE WHEN actor_id IS NULL THEN 'UNKNOWN' WHEN actor_id=user_id THEN 'SELF' ELSE 'STAFF' END) FROM club_application_history
                 WHERE club_id=$1 AND academic_year=$2 AND user_id=$3 AND local_revision>$4 ORDER BY local_revision LIMIT 51")
                .bind(club).bind(r.year).bind(target).bind(r.after_id).fetch_all(db).await.map_err(error)?;
            return Ok(page(rows, "id"));
        }
        Apply if target != actor => return Err(denied()),
        Approve | Reject if !staff => return Err(denied()),
        Leave if target != actor && !staff => return Err(denied()),
        Unspecified => return Err(invalid()),
        _ => {}
    }
    if matches!(action, Apply | Approve) {
        if !active {
            return Err(Status::failed_precondition(
                "활성 동아리만 가입할 수 있습니다.",
            ));
        }
        sqlx::query("SELECT s.user_id FROM student_profiles s JOIN users u ON u.id=s.user_id WHERE s.user_id=$1 AND u.status='ACTIVE' AND u.account_type='STUDENT' FOR SHARE OF s,u")
            .bind(target).fetch_optional(&mut *db).await.map_err(error)?.ok_or_else(missing)?;
    }
    let last:Option<String>=sqlx::query_scalar("SELECT action FROM club_application_state WHERE club_id=$1 AND academic_year=$2 AND user_id=$3")
        .bind(club).bind(r.year).bind(target).fetch_optional(&mut *db).await.map_err(error)?;
    let member:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM school_club_members WHERE club_id=$1 AND academic_year=$2 AND user_id=$3 AND left_at IS NULL)")
        .bind(club).bind(r.year).bind(target).fetch_one(&mut *db).await.map_err(error)?;
    if action == Apply {
        let (recent,yearly):(i64,i64)=sqlx::query_as("SELECT count(*) FILTER (WHERE recorded_at > statement_timestamp()-interval '1 hour'),count(*) FROM club_application_history WHERE club_id=$1 AND academic_year=$2 AND user_id=$3 AND action='APPLY'")
            .bind(club).bind(r.year).bind(target).fetch_one(&mut *db).await.map_err(error)?;
        if recent >= 6 || yearly >= 48 {
            return Err(Status::resource_exhausted(
                "동아리 재신청 한도에 도달했습니다.",
            ));
        }
    }
    let pending = last.as_deref() == Some("APPLY");
    match action {
        Apply if !member && !pending => {}
        Approve if pending && !member => {
            sqlx::query("INSERT INTO school_club_members(club_id,academic_year,user_id) VALUES ($1,$2,$3)
                ON CONFLICT(club_id,user_id,academic_year) DO UPDATE SET left_at=NULL,joined_at=statement_timestamp(),role='MEMBER'")
                .bind(club).bind(r.year).bind(target).execute(&mut *db).await.map_err(error)?;
        }
        Reject if pending && !member => {}
        Leave if pending || member => {
            sqlx::query("UPDATE school_club_members SET left_at=statement_timestamp() WHERE club_id=$1 AND academic_year=$2 AND user_id=$3 AND left_at IS NULL")
                .bind(club).bind(r.year).bind(target).execute(&mut *db).await.map_err(error)?;
        }
        _ => {
            return Err(Status::failed_precondition(
                "현재 가입 상태에서 처리할 수 없습니다.",
            ));
        }
    }
    let revision:i64=sqlx::query_scalar("INSERT INTO club_application_history(club_id,academic_year,user_id,action,actor_id) VALUES($1,$2,$3,$4,$5) RETURNING local_revision")
        .bind(club).bind(r.year).bind(target).bind(action.as_str_name()).bind(actor).fetch_one(db).await.map_err(error)?;
    Ok(json!({"userId":target,"action":action.as_str_name(),"revision":revision}))
}
