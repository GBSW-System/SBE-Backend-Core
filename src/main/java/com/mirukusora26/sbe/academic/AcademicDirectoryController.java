package com.mirukusora26.sbe.academic;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.grpc.school.v1.*;
import io.grpc.ManagedChannel;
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

import java.util.ArrayList;
import java.util.Locale;
import java.util.function.Function;

import static org.springframework.http.HttpMethod.*;

/** 학사 목록, 기준일별 배정, 동아리 가입과 학적 일괄 변경을 HTTP로 제공한다. */
@RestController
public class AcademicDirectoryController {
    /** 세션에서 학생을 식별하는 본인 배정 조회 경로. */
    private static final String ME = "/me/placement";
    /** 대상 학생 ID를 지정하는 학적 배정 조회 경로. */
    private static final String PLACEMENT = "/academic/students/{studentId}/placement";
    /** 특정 학급 구성원을 조회하는 경로. */
    private static final String ROSTER = "/academic/classes/{classId}/roster";
    /** URL에서 허용하는 다섯 학사 카탈로그의 목록 경로. */
    private static final String CATALOG = "/academic/{catalog:years|semesters|classes|departments|clubs}";
    /** 카탈로그와 항목 ID를 조합한 상세 경로. */
    private static final String DETAIL = CATALOG + "/{id}";
    /** 학년도와 학기에 한해 현재 항목을 조회하는 경로. */
    private static final String CURRENT = "/academic/{catalog:years|semesters}/current";
    /** 학급에 담임을 배정하는 경로. */
    private static final String HOMEROOM = "/academic/classes/{id}/homeroom";
    /** 학과와 동아리의 조직 등록 경로. */
    private static final String ORG = "/academic/{catalog:departments|clubs}";
    /** 동아리와 학년도로 회원 범위를 정하는 공통 경로. */
    private static final String MEMBERSHIP = "/academic/clubs/{clubId}/years/{year}";
    /** 해당 학년도 동아리의 신청 등록 및 신청자 조회 경로. */
    private static final String APPLICATIONS = MEMBERSHIP + "/applications";
    /** 승인된 동아리 회원 조회 경로. */
    private static final String MEMBERS = MEMBERSHIP + "/members";
    /** 특정 회원의 가입 승인 및 탈퇴 경로. */
    private static final String MEMBER = MEMBERS + "/{userId}";
    /** 개별 가입 신청을 거절하는 경로. */
    private static final String REJECTION = APPLICATIONS + "/{userId}/rejection";
    /** 동아리와 학년도를 기준으로 사용자 가입 이력을 읽는 경로. */
    private static final String HISTORY = MEMBER + "/history";
    /** 원본 배정 이력에 정정을 요청하는 경로. */
    private static final String CORRECTIONS = "/academic/enrollments/{id}/corrections";
    /** 변경 사항을 적용하기 전 일괄 배정을 검토하는 경로. */
    private static final String PREVIEW = "/academic/batches/preview";
    /** 미리보기 식별자로 검토한 일괄 작업을 적용하는 경로. */
    private static final String APPLY = "/academic/batches/{id}/apply";

    /**
     * Spring Security가 이 도메인의 조회 요청을 식별할 HTTP 메서드와 경로를 모은다.
     *
     * @return 허용할 조회 요청 매처 목록
     */
    public static RequestMatcher[] readMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        var result = new ArrayList<RequestMatcher>();
        for (String path : new String[]{ME, PLACEMENT, ROSTER, CATALOG, DETAIL, CURRENT, MEMBERS, APPLICATIONS, HISTORY}) {
            result.add(p.matcher(GET, path));
        }
        return result.toArray(RequestMatcher[]::new);
    }

    /**
     * CSRF 예외 및 접근 규칙에 등록할 이 도메인의 변경 요청 경로를 지정한다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{p.matcher(PATCH, DETAIL), p.matcher(PUT, HOMEROOM), p.matcher(POST, ORG),
                p.matcher(POST, APPLICATIONS), p.matcher(POST, REJECTION), p.matcher(PUT, MEMBER), p.matcher(DELETE, MEMBER),
                p.matcher(POST, CORRECTIONS), p.matcher(POST, PREVIEW), p.matcher(POST, APPLY)};
    }

    /** Rust의 해당 도메인 RPC를 호출할 기본 블로킹 스텁이다. */
    private final AcademicDirectoryGrpc.AcademicDirectoryBlockingStub stub;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;
    /**
     * 공유 gRPC 채널로 학사 디렉터리 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    AcademicDirectoryController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = AcademicDirectoryGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    /**
     * 호출자 인증을 붙여 학사 RPC를 실행한 뒤 반환된 JSON 문서를 파싱한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param action 인증된 스텁으로 실행할 학사 디렉터리 RPC
     * @return 공유 캐시에 저장되지 않는 학사 조회 결과
     */
    private ResponseEntity<JsonNode> call(String bearer, Function<AcademicDirectoryGrpc.AcademicDirectoryBlockingStub, SchoolDocument> action) {
        var response = action.apply(gateway.forSession(stub, bearer));
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(json.readTree(response.getJson()));
    }
    /**
     * 학생이 기준일에 속한 학급을 확인한다. 본인용 경로에서는 학생 ID를 지정하지 않는다.
     *
     * @param studentId 배정 또는 이력을 확인할 학생 ID. 본인 조회 경로에서는 생략
     * @param date 조회 기준일
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 코어가 계산한 기준일의 배정 정보
     */
    @GetMapping({ME, PLACEMENT})
    ResponseEntity<JsonNode> placement(@PathVariable(required = false) Long studentId, @RequestParam(required = false) String date,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = DirectoryPlacementRequest.newBuilder();
        // 본인용 경로에는 대상 ID가 없다. 코어가 인증된 사용자로 대상을 결정하게 한다.
        if (studentId != null) req.setStudentId(studentId);
        if (date != null) req.setDate(date);
        return call(bearer, s -> s.getPlacement(req.build()));
    }
    /**
     * 지정 학급의 기준일별 학생 명단을 커서 다음부터 조회한다.
     *
     * @param classId 대상 학급의 ID
     * @param date 조회 기준일
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 권한 범위 안의 학급 명단 페이지
     */
    @GetMapping(ROSTER)
    ResponseEntity<JsonNode> roster(@PathVariable long classId, @RequestParam(required = false) String date,
            @RequestParam(defaultValue = "0") long afterId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = DirectoryRosterRequest.newBuilder().setClassId(classId).setAfterStudentId(afterId);
        if (date != null) req.setDate(date);
        return call(bearer, s -> s.getRoster(req.build()));
    }
    /**
     * 경로의 학사 목록 이름을 Protobuf 열거값으로 바꾼다.
     *
     * @param catalog 경로에서 받은 학사 카탈로그 종류
     * @return 코어에 전달할 학사 목록 유형
     */
    private static SchoolCatalog catalog(String catalog) { return SchoolCatalog.valueOf(catalog.toUpperCase(Locale.ROOT)); }

    /**
     * 학사 목록의 한 페이지를 요청하며 학년도가 지정된 경우 필터에 포함한다.
     *
     * @param catalog 경로에서 받은 학사 카탈로그 종류
     * @param year 대상 학년도
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 요청한 목록의 페이지
     */
    @GetMapping(CATALOG)
    ResponseEntity<JsonNode> list(@PathVariable String catalog, @RequestParam(required = false) Integer year,
            @RequestParam(defaultValue = "0") long afterId, @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogRead.newBuilder().setCatalog(catalog(catalog)).setAfterId(afterId);
        if (year != null) req.setYear(year);
        return call(bearer, s -> s.readCatalog(req.build()));
    }
    /**
     * 지정한 학사 목록에서 ID로 단일 항목을 찾는다.
     *
     * @param catalog 경로에서 받은 학사 카탈로그 종류
     * @param id 대상 리소스 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 학사 항목의 상세 정보
     */
    @GetMapping(DETAIL)
    ResponseEntity<JsonNode> detail(@PathVariable String catalog, @PathVariable long id,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogRead.newBuilder().setCatalog(catalog(catalog)).setId(id).build();
        return call(bearer, s -> s.readCatalog(req));
    }
    /**
     * 현재 시점에 해당하는 학사 목록 항목을 코어에 질의한다.
     *
     * @param catalog 경로에서 받은 학사 카탈로그 종류
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 현재 학년도 또는 학기 정보
     */
    @GetMapping(CURRENT)
    ResponseEntity<JsonNode> current(@PathVariable String catalog, @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogRead.newBuilder().setCatalog(catalog(catalog)).setCurrent(true).build();
        return call(bearer, s -> s.readCatalog(req));
    }
    /**
     * 요청 필드를 JSON 형태로 코어에 보내 조직 항목을 등록한다.
     *
     * @param catalog 경로에서 받은 학사 카탈로그 종류
     * @param fields 코어에 전달할 학사 작업의 JSON 필드
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 생성된 조직 항목을 담은 HTTP 201 응답
     */
    @PostMapping(ORG)
    ResponseEntity<JsonNode> create(@PathVariable String catalog, @RequestBody ObjectNode fields,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogWrite.newBuilder().setCatalog(catalog(catalog)).setFieldsJson(fields.toString()).build();
        var result = call(bearer, s -> s.saveCatalog(req));
        return ResponseEntity.status(HttpStatus.CREATED).cacheControl(CacheControl.noStore()).body(result.getBody());
    }
    /**
     * 경로의 목록 유형과 ID로 수정할 대상을 정하고 변경 필드를 전송한다.
     *
     * @param catalog 경로에서 받은 학사 카탈로그 종류
     * @param id 대상 리소스 ID
     * @param fields 코어에 전달할 학사 작업의 JSON 필드
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 코어가 반환한 변경 결과
     */
    @PatchMapping(DETAIL)
    ResponseEntity<JsonNode> update(@PathVariable String catalog, @PathVariable long id, @RequestBody ObjectNode fields,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogWrite.newBuilder().setCatalog(catalog(catalog)).setId(id).setFieldsJson(fields.toString()).build();
        return call(bearer, s -> s.saveCatalog(req));
    }
    /**
     * 학급의 담임 배정 변경을 코어에 요청한다.
     *
     * @param id 대상 리소스 ID
     * @param fields {@code expectedRevision}, {@code homeroomTeacherId} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 변경된 담임 배정 결과
     */
    @PutMapping(HOMEROOM)
    ResponseEntity<JsonNode> homeroom(@PathVariable long id, @RequestBody ObjectNode fields,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        if (fields.size() != 2 || !fields.has("expectedRevision") || !fields.has("homeroomTeacherId")) {
            throw io.grpc.Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return update("classes", id, fields, bearer);
    }

    /**
     * 동아리와 학년도를 고정하고 요청한 회원 작업에 필요한 대상 ID와 커서를 전달한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param clubId 대상 동아리 ID
     * @param year 대상 학년도
     * @param user 대상 사용자 ID
     * @param action 조회·승인·탈퇴 등 수행할 회원 작업
     * @param after 이 위치 다음 항목부터 조회할 커서
     * @return 회원 작업의 결과 문서
     */
    private ResponseEntity<JsonNode> membership(String bearer, long clubId, int year, Long user, MembershipAction action, long after) {
        var req = ClubMembershipRequest.newBuilder().setClubId(clubId).setYear(year).setAction(action).setAfterId(after);
        if (user != null) req.setUserId(user);
        return call(bearer, s -> s.clubMembership(req.build()));
    }

    /**
     * 학년도별 동아리 회원 목록을 조회한다.
     *
     * @param clubId 대상 동아리 ID
     * @param year 대상 학년도
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 회원 목록 페이지
     */
    @GetMapping(MEMBERS)
    ResponseEntity<JsonNode> members(@PathVariable long clubId, @PathVariable int year, @RequestParam(defaultValue = "0") long afterId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, null, MembershipAction.MEMBERS, afterId);
    }
    /**
     * 해당 학년도 동아리의 가입 신청 목록을 조회한다.
     *
     * @param clubId 대상 동아리 ID
     * @param year 대상 학년도
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 가입 신청 페이지
     */
    @GetMapping(APPLICATIONS)
    ResponseEntity<JsonNode> applications(@PathVariable long clubId, @PathVariable int year, @RequestParam(defaultValue = "0") long afterId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, null, MembershipAction.APPLICATIONS, afterId);
    }
    /**
     * 현재 사용자가 지정한 학년도의 동아리에 가입 신청한다.
     *
     * @param clubId 대상 동아리 ID
     * @param year 대상 학년도
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 접수된 가입 신청의 처리 결과
     */
    @PostMapping(APPLICATIONS)
    ResponseEntity<JsonNode> apply(@PathVariable long clubId, @PathVariable int year,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, null, MembershipAction.APPLY, 0);
    }
    /**
     * 대상 사용자의 동아리 가입을 승인하도록 요청한다.
     *
     * @param clubId 대상 동아리 ID
     * @param year 대상 학년도
     * @param userId 대상 사용자 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 승인 처리 결과
     */
    @PutMapping(MEMBER)
    ResponseEntity<JsonNode> approve(@PathVariable long clubId, @PathVariable int year, @PathVariable long userId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, userId, MembershipAction.APPROVE, 0);
    }
    /**
     * 대상 사용자의 동아리 가입 신청을 거절하도록 요청한다.
     *
     * @param clubId 대상 동아리 ID
     * @param year 대상 학년도
     * @param userId 대상 사용자 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 신청 거절 처리 결과
     */
    @PostMapping(REJECTION)
    ResponseEntity<JsonNode> reject(@PathVariable long clubId, @PathVariable int year, @PathVariable long userId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, userId, MembershipAction.REJECT, 0);
    }
    /**
     * 대상 사용자의 해당 학년도 동아리 탈퇴를 처리한다.
     *
     * @param clubId 대상 동아리 ID
     * @param year 대상 학년도
     * @param userId 대상 사용자 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 회원 상태 변경 결과
     */
    @DeleteMapping(MEMBER)
    ResponseEntity<JsonNode> leave(@PathVariable long clubId, @PathVariable int year, @PathVariable long userId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, userId, MembershipAction.LEAVE, 0);
    }
    /**
     * 특정 사용자의 학년도별 동아리 가입·탈퇴 처리 이력을 조회한다.
     *
     * @param clubId 대상 동아리 ID
     * @param year 대상 학년도
     * @param userId 대상 사용자 ID
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 회원 이력 페이지
     */
    @GetMapping(HISTORY)
    ResponseEntity<JsonNode> history(@PathVariable long clubId, @PathVariable int year, @PathVariable long userId,
            @RequestParam(defaultValue = "0") long afterId, @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, userId, MembershipAction.HISTORY, afterId);
    }
    /**
     * 학적 배정 이력에 대한 정정 요청을 코어로 전달한다.
     *
     * @param id 대상 리소스 ID
     * @param fields 코어에 전달할 학사 작업의 JSON 필드
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 원본 이력에 연결된 정정 결과
     */
    @PostMapping(CORRECTIONS)
    ResponseEntity<JsonNode> correct(@PathVariable long id, @RequestBody ObjectNode fields,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = PlacementCorrectionRequest.newBuilder().setEnrollmentId(id).setFieldsJson(fields.toString()).build();
        return call(bearer, s -> s.correctPlacement(req));
    }
    /**
     * 학생 일괄 배정 요청을 코어에서 미리 검토할 수 있게 한다.
     *
     * @param fields 코어에 전달할 학사 작업의 JSON 필드
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 검토 결과와 후속 적용에 쓸 미리보기 식별 정보
     */
    @PostMapping(PREVIEW)
    ResponseEntity<JsonNode> preview(@RequestBody ObjectNode fields, @RequestHeader(value = "Authorization", required = false) String bearer) {
        return call(bearer, s -> s.previewBatch(SchoolBatchPreview.newBuilder().setFieldsJson(fields.toString()).build()));
    }
    /**
     * 이미 생성된 미리보기 ID로 일괄 배정 적용을 요청한다.
     *
     * @param id 미리보기에서 발급된 일괄 배정 작업 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 코어에서 적용한 일괄 배정 결과
     */
    @PostMapping(APPLY)
    ResponseEntity<JsonNode> applyBatch(@PathVariable String id, @RequestHeader(value = "Authorization", required = false) String bearer) {
        return call(bearer, s -> s.applyBatch(SchoolBatchApply.newBuilder().setBatchId(id).build()));
    }
    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param error 코어 호출에서 발생한 gRPC 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> error(StatusRuntimeException error) {
        return switch (error.getStatus().getCode()) {
            case ALREADY_EXISTS -> ApiError.response(HttpStatus.CONFLICT, "ACADEMIC_DUPLICATE");
            case FAILED_PRECONDITION -> ApiError.response(HttpStatus.CONFLICT, "ACADEMIC_STATE_CONFLICT");
            default -> ApiError.fromGrpc(error, "ACADEMIC_NOT_FOUND", "REVISION_CONFLICT");
        };
    }
    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalid() { return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT"); }
}
