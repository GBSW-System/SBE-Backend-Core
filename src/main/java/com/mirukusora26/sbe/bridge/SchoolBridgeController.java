package com.mirukusora26.sbe.bridge;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.bridge.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import static com.mirukusora26.sbe.web.JsonInput.requireLong;
import static com.mirukusora26.sbe.web.JsonInput.requireString;
import static org.springframework.http.HttpMethod.*;

/** 서브 서비스가 볼 수 있는 학급 범위, 명단 동기화, 사용자 위임 토큰을 관리한다. */
@RestController
public class SchoolBridgeController {
    /** 서비스가 열람할 수 있는 학급 목록 경로. */
    private static final String SCOPES = "/admin/services/{serviceId}/roster-scopes";
    /** 서비스 열람 범위에서 학급 하나를 추가·제거하는 경로. */
    private static final String SCOPE = SCOPES + "/{classId}";
    /** 서비스 계정의 명단 동기화 시작 경로. */
    private static final String SNAPSHOTS = "/service-account/roster/snapshots";
    /** 스냅숏의 기준 시점에 해당하는 명단 조회 경로. */
    private static final String ROWS = SNAPSHOTS + "/{snapshotId}";
    /** 스냅숏과 연속해서 적용할 명단 변경분 조회 경로. */
    private static final String CHANGES = ROWS + "/changes";
    /** 사용자 세션으로 위임 토큰을 요청하는 경로. */
    private static final String DELEGATE = "/me/delegations";
    /** 서비스 계정이 사용자의 위임을 검증하는 경로. */
    private static final String RESOLVE = "/service-account/delegations/resolve";
    /** 사용자의 위임에 따라 학급 명단을 조회하는 경로. */
    private static final String ROSTER = "/service-account/delegations/roster";
    /** Rust의 해당 도메인 RPC를 호출할 기본 블로킹 스텁이다. */
    private final SchoolBridgeGrpc.SchoolBridgeBlockingStub stub;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;

    /**
     * 공유 gRPC 채널로 명단 동기화와 위임 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    SchoolBridgeController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = SchoolBridgeGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }
    /**
     * Spring Security가 이 도메인의 조회 요청을 식별할 HTTP 메서드와 경로를 모은다.
     *
     * @return 허용할 조회 요청 매처 목록
     */
    public static RequestMatcher[] readMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{p.matcher(GET, SCOPES),p.matcher(GET, ROWS),p.matcher(GET, CHANGES)};
    }
    /**
     * CSRF 예외 및 접근 규칙에 등록할 이 도메인의 변경 요청 경로를 지정한다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{p.matcher(PUT,SCOPE),p.matcher(DELETE,SCOPE),p.matcher(POST,SNAPSHOTS),
                p.matcher(POST,DELEGATE),p.matcher(POST,RESOLVE),p.matcher(POST,ROSTER)};
    }
    /**
     * 응답에 캐시 저장 금지를 적용해 호출자에게만 처리 결과를 전달한다.
     *
     * @param <T> 응답 본문 또는 페이지 항목 타입
     * @param body 응답으로 보낼 본문
     * @return 본문과 no-store 헤더를 담은 HTTP 200 응답
     */
    private static <T> ResponseEntity<T> ok(T body) { return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body); }
    /**
     * 서비스의 명단 열람 범위에 포함된 학급을 학급 ID 커서로 조회한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param serviceId 대상 서비스 ID
     * @param afterClassId 직전 페이지에서 마지막으로 읽은 학급 ID
     * @return 범위 리비전, 학급 ID 목록, 후속 페이지 유무
     */
    @GetMapping(SCOPES)
    ResponseEntity<ObjectNode> scopes(@RequestHeader(value="Authorization",required=false) String bearer,
            @PathVariable long serviceId,@RequestParam(defaultValue="0") long afterClassId){
        var page=gateway.forSession(stub,bearer).listRosterScopes(ScopeListRequest.newBuilder()
                .setServiceId(serviceId).setAfterClassId(afterClassId).build());
        var out=json.createObjectNode().put("revision",page.getRevision()).put("hasMore",page.getHasMore());
        var ids=out.putArray("classIds");page.getClassIdsList().forEach(id -> ids.add(id.longValue()));
        return ok(out);
    }
    /**
     * 학급 열람 허용 여부와 기대 리비전을 설정해 서비스 범위를 변경한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param service 대상 서비스 ID
     * @param cls 대상 학급의 ID
     * @param expected 호출자가 마지막으로 확인한 리비전
     * @param grant true이면 학급 명단 접근을 부여하고 false이면 회수
     * @return 변경 후 범위 리비전
     */
    private ResponseEntity<ObjectNode> set(String bearer,long service,long cls,long expected,boolean grant){
        var v=gateway.forSession(stub,bearer).setRosterScope(RosterScope.newBuilder().setServiceId(service)
                .setClassId(cls).setGranted(grant).setExpectedRevision(expected).build());
        return ok(json.createObjectNode().put("revision",v.getRevision()));
    }
    /**
     * 서비스의 명단 열람 범위에 학급을 추가한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param serviceId 대상 서비스 ID
     * @param classId 대상 학급의 ID
     * @param body {@code expectedRevision} 값을 읽을 JSON 본문
     * @return 학급 추가 후 범위 리비전
     */
    @PutMapping(SCOPE)
    ResponseEntity<ObjectNode> grant(@RequestHeader(value="Authorization",required=false) String bearer,
            @PathVariable long serviceId,@PathVariable long classId,@RequestBody ObjectNode body){
        return set(bearer,serviceId,classId,requireLong(body.get("expectedRevision")),true);
    }
    /**
     * 서비스가 해당 학급의 명단을 읽을 수 있는 권한을 회수한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param serviceId 대상 서비스 ID
     * @param classId 대상 학급의 ID
     * @param expectedRevision 호출자가 마지막으로 확인한 리비전
     * @return 학급 제외 후 범위 리비전
     */
    @DeleteMapping(SCOPE)
    ResponseEntity<ObjectNode> revoke(@RequestHeader(value="Authorization",required=false) String bearer,
            @PathVariable long serviceId,@PathVariable long classId,@RequestParam long expectedRevision){
        return set(bearer,serviceId,classId,expectedRevision,false);
    }
    /**
     * 호출한 서비스의 명단 스냅숏을 열어 초기 데이터와 변경분을 이어서 읽게 한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 스냅숏 ID, 변경 커서, 만료 시각
     */
    @PostMapping(SNAPSHOTS)
    ResponseEntity<ObjectNode> start(@RequestHeader(value="Authorization",required=false) String bearer){
        var value=gateway.forSession(stub,bearer).startSnapshot(Empty.getDefaultInstance());
        return ok(json.createObjectNode().put("snapshotId",value.getSnapshotId())
                .put("changeCursor",value.getChangeCursor()).put("expiresAt",value.getExpiresAt()));
    }
    /**
     * 스냅숏 명단과 변경분 조회에 공통으로 쓰는 페이지 인자를 조립한다.
     *
     * @param snapshotId 코어가 발급한 명단 스냅숏 ID
     * @param after 이 위치 다음 항목부터 조회할 커서
     * @param limit 한 번에 요청할 항목 수
     * @return 스냅숏 ID·커서·한도를 담은 RPC 요청
     */
    private PageRequest page(String snapshotId,long after,int limit){
        return PageRequest.newBuilder().setSnapshotId(snapshotId).setAfter(after).setLimit(limit).build();
    }
    /**
     * 명단 행의 선택적 필드는 코어가 값을 제공한 경우에만 JSON에 넣는다.
     *
     * @param page 코어에서 반환한 명단 페이지
     * @return 명단 항목과 다음 커서를 담은 응답
     */
    private ResponseEntity<ObjectNode> render(RosterPage page){
        var out=json.createObjectNode().put("nextCursor",page.getNextCursor()).put("hasMore",page.getHasMore());
        var rows=out.putArray("entries");
        for(var item:page.getEntriesList()){
            var row=rows.addObject().put("enrollmentId",item.getEnrollmentId()).put("revision",item.getRevision()).put("operation",item.getOperation());
            if(item.hasStudentId())row.put("studentId",item.getStudentId());
            if(item.hasAcademicYear())row.put("academicYear",item.getAcademicYear());
            if(item.hasClassId())row.put("classId",item.getClassId());
            if(item.hasStudentNumber())row.put("studentNumber",item.getStudentNumber());
            if(item.hasStatus())row.put("status",item.getStatus());
        }
        return ok(out);
    }
    /**
     * 스냅숏을 만들 때의 명단을 커서 다음 행부터 읽는다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param snapshotId 코어가 발급한 명단 스냅숏 ID
     * @param after 이 위치 다음 항목부터 조회할 커서
     * @param limit 한 번에 요청할 항목 수
     * @return 서비스에 공개된 명단 페이지
     */
    @GetMapping(ROWS)
    ResponseEntity<ObjectNode> rows(@RequestHeader(value="Authorization",required=false) String bearer,@PathVariable String snapshotId,
            @RequestParam(defaultValue="0") long after,@RequestParam(defaultValue="50") int limit){
        return render(gateway.forSession(stub,bearer).readSnapshot(page(snapshotId,after,limit)));
    }
    /**
     * 명단 스냅숏의 기준점 이후 변경을 커서 순서대로 조회한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param snapshotId 코어가 발급한 명단 스냅숏 ID
     * @param after 이 위치 다음 항목부터 조회할 커서
     * @param limit 한 번에 요청할 항목 수
     * @return 명단에 반영할 변경 항목과 다음 커서
     */
    @GetMapping(CHANGES)
    ResponseEntity<ObjectNode> changes(@RequestHeader(value="Authorization",required=false) String bearer,@PathVariable String snapshotId,
            @RequestParam long after,@RequestParam(defaultValue="50") int limit){
        return render(gateway.forSession(stub,bearer).readChanges(page(snapshotId,after,limit)));
    }
    // Spring MVC의 요청·응답 디버그 로그도 DTO의 문자열 표현을 사용한다.
    /**
     * 사용자가 지정 서비스에 건네는 위임 토큰과 만료 시각이다.
     *
     * @param token 해당 작업에 사용할 원본 토큰
     * @param expiresAt 위임 토큰 또는 스냅숏의 만료 시각 문자열
     */
    record DelegationToken(String token, String expiresAt) {
        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override public String toString() { return "DelegationToken[redacted]"; }
    }

    /**
     * 서브 서비스가 위임을 확인할 때 제시하는 토큰·작업 범위와 선택적 학급·주차다.
     *
     * @param token 사용자로부터 전달받은 위임 토큰
     * @param scope 서비스가 요청하는 위임 작업 범위
     * @param classId 대상 학급의 ID
     * @param weekOf 날짜별 학급 배정의 기준 주
     * @param requireStudent 학생 전용 요청에서만 계정 유형을 확인한다.
     */
    record ResolutionBody(JsonNode token, JsonNode scope, JsonNode classId, JsonNode weekOf, JsonNode requireStudent) {
        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override public String toString() { return "ResolutionBody[redacted]"; }

        /**
         * 토큰과 scope의 JSON 타입을 확인하고 선택한 학급 ID를 RPC 요청에 담는다.
         *
         * @return 추가 조건을 지정할 수 있는 위임 검증 요청 빌더
         */
        ResolveRequest.Builder request() {
            if (token == null || !token.isString() || scope == null || !scope.isString()) {
                throw Status.INVALID_ARGUMENT.asRuntimeException();
            }
            var request = ResolveRequest.newBuilder().setToken(token.stringValue()).setScope(scope.stringValue());
            if (classId != null && !classId.isNull()) {
                if (!classId.isIntegralNumber() || !classId.canConvertToLong()) {
                    throw Status.INVALID_ARGUMENT.asRuntimeException();
                }
                request.setClassId(classId.longValue());
            }
            return request;
        }
    }

    /**
     * 사용자 세션으로 대상 서비스와 scope에 묶인 위임 토큰을 발급한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param body {@code serviceId}, {@code scope}, {@code classId} 값을 읽을 JSON 본문
     * @return 위임 토큰과 만료 시각
     */
    @PostMapping(DELEGATE)
    ResponseEntity<DelegationToken> issue(@RequestHeader(value="Authorization",required=false) String bearer,
            @RequestBody ObjectNode body) {
        var req=DelegationRequest.newBuilder().setServiceId(requireLong(body.get("serviceId"))).setScope(requireString(body.get("scope")));
        if(body.hasNonNull("classId"))req.setClassId(requireLong(body.get("classId")));
        var result=gateway.forSession(stub,bearer).delegate(req.build());
        return ok(new DelegationToken(result.getToken(), result.getExpiresAt()));
    }

    /**
     * 서비스 계정이 제공한 위임 토큰을 확인하고 코어에서 확인된 사용자를 반환한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param body 클라이언트가 전송한 JSON 본문
     * @return 사용자·서비스 ID와 요청 범위에 따라 제공되는 학급 배정
     */
    @PostMapping(RESOLVE)
    ResponseEntity<ObjectNode> resolve(@RequestHeader(value="Authorization",required=false) String bearer,
            @RequestBody ResolutionBody body) {
        var request = body.request();
        var student = body.requireStudent();
        if (student != null && !student.isNull() && !student.isBoolean()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        var week = body.weekOf();
        if (week != null && !week.isNull()) {
            if (!week.isString()) throw Status.INVALID_ARGUMENT.asRuntimeException();
            request.setWeekOf(week.stringValue());
        }
        var subject = gateway.forSession(stub,bearer).resolve(request.build());
        var out = json.createObjectNode().put("userId",subject.getUserId()).put("serviceId",subject.getServiceId());
        // 일반 위임 응답에는 계정 유형을 노출하지 않는다. 구버전 Rust의 누락 필드로 승인할 수 없다.
        if (student != null && student.isBoolean() && student.booleanValue()) {
            if (!subject.hasIsStudent()) throw Status.UNAVAILABLE.asRuntimeException();
            if (!subject.getIsStudent()) throw Status.PERMISSION_DENIED.asRuntimeException();
            out.put("isStudent", true);
        }
        if (subject.hasClassId()) out.put("classId",subject.getClassId());
        if (subject.getDaysCount() > 0) {
            var days = out.putArray("days");
            for (var day : subject.getDaysList()) {
                var item = days.addObject().put("date", day.getDate());
                // 배정이 없는 날은 날짜만 돌려줘야 주중 반 이동을 올바르게 해석할 수 있다.
                if (day.hasClassId()) item.put("classId", day.getClassId());
            }
        }
        return ok(out);
    }

    /**
     * 위임 토큰으로 읽을 수 있는 학급 명단을 페이지 단위로 요청한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param body 클라이언트가 전송한 JSON 본문
     * @param after 이 위치 다음 항목부터 조회할 커서
     * @param limit 한 번에 요청할 항목 수
     * @return 접근 가능한 명단 항목과 다음 커서
     */
    @PostMapping(ROSTER)
    ResponseEntity<ObjectNode> roster(@RequestHeader(value="Authorization",required=false) String bearer,
            @RequestBody ResolutionBody body, @RequestParam(defaultValue="0") long after,
            @RequestParam(defaultValue="50") int limit) {
        return render(gateway.forSession(stub,bearer).delegatedRoster(body.request().setAfter(after).setLimit(limit).build()));
    }
    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> error(StatusRuntimeException e){
        return ApiError.fromGrpc(e,"RESOURCE_NOT_FOUND","SCOPE_REVISION_CONFLICT");
    }
    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler({HttpMessageNotReadableException.class,MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> malformed(){return ApiError.response(HttpStatus.BAD_REQUEST,"INVALID_ARGUMENT");}
}
