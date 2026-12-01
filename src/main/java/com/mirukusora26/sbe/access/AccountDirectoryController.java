package com.mirukusora26.sbe.access;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import static org.springframework.http.HttpMethod.*;

import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.directory.v1.*;

import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;

import jakarta.servlet.http.HttpServletRequest;

import org.springframework.http.CacheControl;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;

import tools.jackson.core.JacksonException;
import tools.jackson.databind.DeserializationFeature;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import java.io.IOException;
import java.util.List;
import java.util.function.Function;

import static com.mirukusora26.sbe.web.JsonInput.requireBoolean;
import static com.mirukusora26.sbe.web.JsonInput.requireLong;
import static com.mirukusora26.sbe.web.JsonInput.requireString;

/** 계정 초대·복구와 세션, 개인정보, 역할·권한 목록을 HTTP API로 제공한다. */
@RestController
public class AccountDirectoryController {
    /** 관리자용 사용자 목록과 단일 사용자 경로. */
    private static final String USERS = "/admin/users", USER = USERS + "/{userId}";
    /** 관리자가 지정 사용자에게 초대 또는 재설정 티켓을 발급하는 경로. */
    private static final String INVITE = USER + "/invitations", RESET = USER + "/password-resets";
    /** 계정 활성화, 비밀번호 재설정 접수·완료 및 본인 비밀번호 변경 경로. */
    private static final String ACTIVATE = "/auth/activate",
            COMPLETE = "/auth/password-reset/complete",
            REQUEST = "/auth/password-reset/requests",
            REQUESTS = "/admin/password-reset/requests",
            PASSWORD = "/me/password";
    /** 공개 프로필과 분리된 개인정보·환경설정·세션용 경로. */
    private static final String PRIVATE = "/private-profile",
            PREFS = "/me/preferences",
            SESSIONS = "/me/sessions";
    /** 역할과 권한을 선택하는 카탈로그 목록·상세 경로. */
    private static final String CATALOG = "/admin/{collection:roles|permissions}",
            ENTRY = CATALOG + "/{entryId}";
    /** 특정 서비스에 등록한 권한만 조회하는 경로. */
    private static final String SERVICE_PERMISSIONS = "/admin/services/{serviceId}/permissions";
    /** 역할과 권한의 연결 목록 및 단일 연결 변경 경로. */
    private static final String LINKS = "/admin/roles/{roleId}/permissions",
            LINK = LINKS + "/{permissionId}";

    /**
     * Spring Security가 이 도메인의 조회 요청을 식별할 HTTP 메서드와 경로를 모은다.
     *
     * @return 허용할 조회 요청 매처 목록
     */
    public static RequestMatcher[] readMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
            p.matcher(GET, "/me"),
            p.matcher(GET, USERS),
            p.matcher(GET, USER),
            p.matcher(GET, REQUESTS),
            p.matcher(GET, SESSIONS),
            p.matcher(GET, PREFS),
            p.matcher(GET, "/me" + PRIVATE),
            p.matcher(GET, USER + PRIVATE),
            p.matcher(GET, CATALOG),
            p.matcher(GET, ENTRY),
            p.matcher(GET, SERVICE_PERMISSIONS),
            p.matcher(GET, LINKS),
            p.matcher(GET, "/me/permissions"),
            p.matcher(GET, USER + "/effective-permissions"),
            p.matcher(GET, "/me/history"),
            p.matcher(GET, USER + "/history")
        };
    }

    /**
     * CSRF 예외 및 접근 규칙에 등록할 이 도메인의 변경 요청 경로를 지정한다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
            p.matcher(POST, INVITE),
            p.matcher(POST, RESET),
            p.matcher(POST, ACTIVATE),
            p.matcher(POST, COMPLETE),
            p.matcher(POST, REQUEST),
            p.matcher(POST, PASSWORD),
            p.matcher(DELETE, REQUESTS + "/{userId}"),
            p.matcher(PATCH, USER),
            p.matcher(DELETE, SESSIONS + "/{sessionId}"),
            p.matcher(DELETE, USER + "/sessions"),
            p.matcher(PATCH, PREFS),
            p.matcher(PATCH, "/me" + PRIVATE),
            p.matcher(PATCH, USER + PRIVATE),
            p.matcher(POST, CATALOG),
            p.matcher(PATCH, ENTRY),
            p.matcher(PUT, LINK),
            p.matcher(DELETE, LINK)
        };
    }

    /** Rust의 해당 도메인 RPC를 호출할 기본 블로킹 스텁이다. */
    private final AccountDirectoryGrpc.AccountDirectoryBlockingStub stub;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;

    /**
     * 공유 gRPC 채널로 계정 디렉터리 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    AccountDirectoryController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = AccountDirectoryGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    /**
     * HTTP Authorization 헤더를 코어에 전달할 계정 디렉터리 스텁에 연결한다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 요청 자격 증명을 담은 스텁
     */
    private AccountDirectoryGrpc.AccountDirectoryBlockingStub session(HttpServletRequest req) {
        return gateway.forSession(stub, req.getHeader("Authorization"));
    }

    // 인증·개인정보 본문은 MVC 디버그 로그로 전달하지 않고, 크기를 제한한 뒤 직접 파싱한다.
    /**
     * 민감한 요청 본문을 최대 16 KiB까지 읽어 하나의 JSON 객체로 파싱한다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 크기와 형식을 확인한 객체
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    private ObjectNode body(HttpServletRequest req) throws IOException {
        byte[] bytes = req.getInputStream().readNBytes(16 * 1024 + 1);
        if (bytes.length > 16 * 1024) throw bad();
        try {
            var node =
                    json.reader()
                            .with(DeserializationFeature.FAIL_ON_TRAILING_TOKENS)
                            .readTree(bytes);
            if (node instanceof ObjectNode object) return object;
        } catch (JacksonException ignored) {
            // 파싱 예외에 들어 있는 원문을 오류 응답이나 로그에 전달하지 않는다.
        }
        throw bad();
    }

    /**
     * 요청 본문이나 필드의 형식이 잘못됐을 때 사용할 오류를 만든다.
     *
     * @return 원본 입력을 포함하지 않는 INVALID_ARGUMENT 예외
     */
    private static StatusRuntimeException bad() {
        return Status.INVALID_ARGUMENT.asRuntimeException();
    }

    /**
     * 명시적인 JSON null은 값을 지울 때 쓰는 빈 문자열로, 문자열은 그 값으로 읽는다.
     *
     * @param b 검사할 필드가 들어 있는 JSON 객체
     * @param key 읽을 JSON 필드 이름
     * @return 삭제를 뜻하는 빈 문자열 또는 입력한 문자열
     */
    private static String nullableText(ObjectNode b, String key) {
        return b.get(key).isNull() ? "" : requireString(b.get(key));
    }

    /**
     * 계정 및 개인정보 응답에 지정한 HTTP 상태와 캐시 저장 금지를 적용한다.
     *
     * @param <T> 응답 본문 또는 페이지 항목 타입
     * @param status 클라이언트에 전달할 HTTP 상태
     * @param value 응답으로 보낼 본문
     * @return 본문과 no-store 헤더를 담은 응답
     */
    private static <T> ResponseEntity<T> response(HttpStatus status, T value) {
        return ResponseEntity.status(status).cacheControl(CacheControl.noStore()).body(value);
    }

    /**
     * 계정 초대나 비밀번호 재설정 때 한 번 사용할 수 있는 토큰과 만료 시각이다.
     *
     * @param token 초대 수락 또는 재설정에 필요한 일회용 토큰
     * @param expiresAt 유효기간이 끝나는 시각
     */
    record Ticket(String token, long expiresAt) {
        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override
        public String toString() {
            return "Ticket[redacted]";
        }
    }

    /**
     * 관리자가 지정한 계정에 로그인 ID와 연결된 초대 토큰을 발급한다.
     *
     * @param userId 대상 사용자 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 일회용 초대 토큰과 만료 시각
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PostMapping(value = INVITE, consumes = "application/json")
    ResponseEntity<Ticket> invite(@PathVariable long userId, HttpServletRequest req)
            throws IOException {
        var ticket =
                session(req)
                        .issueTicket(
                                IssueTicketRequest.newBuilder()
                                        .setUserId(userId)
                                        .setPurpose(TicketPurpose.TICKET_PURPOSE_INVITE)
                                        .setLoginId(requireString(body(req).get("loginId")))
                                        .build());
        return response(HttpStatus.CREATED, new Ticket(ticket.getToken(), ticket.getExpiresAt()));
    }

    /**
     * 관리자가 지정한 사용자에게 비밀번호 재설정 토큰을 발급한다.
     *
     * @param userId 대상 사용자 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 일회용 재설정 토큰과 만료 시각
     */
    @PostMapping(RESET)
    ResponseEntity<Ticket> reset(@PathVariable long userId, HttpServletRequest req) {
        var ticket =
                session(req)
                        .issueTicket(
                                IssueTicketRequest.newBuilder()
                                        .setUserId(userId)
                                        .setPurpose(TicketPurpose.TICKET_PURPOSE_RESET)
                                        .build());
        return response(HttpStatus.CREATED, new Ticket(ticket.getToken(), ticket.getExpiresAt()));
    }

    /**
     * 토큰의 사용 목적과 새 비밀번호를 코어에 전달해 초대 수락 또는 재설정을 완료한다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @param purpose 초대 수락 또는 비밀번호 초기화 중 허용할 용도
     * @return 성공 시 본문 없는 HTTP 204 응답
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    private ResponseEntity<Void> redeem(HttpServletRequest req, TicketPurpose purpose)
            throws IOException {
        var b = body(req);
        gateway.forGateway(stub)
                .redeemTicket(
                        RedeemTicketRequest.newBuilder()
                                .setToken(requireString(b.get("token")))
                                .setPurpose(purpose)
                                .setNewPassword(requireString(b.get("newPassword")))
                                .build());
        return ResponseEntity.noContent().build();
    }

    /**
     * 초대 토큰과 새 비밀번호로 계정 활성화를 요청한다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 성공 시 본문 없는 HTTP 204 응답
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PostMapping(value = ACTIVATE, consumes = "application/json")
    ResponseEntity<Void> activate(HttpServletRequest req) throws IOException {
        return redeem(req, TicketPurpose.TICKET_PURPOSE_INVITE);
    }

    /**
     * 재설정용 토큰과 새 비밀번호로 비밀번호 재설정을 마친다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 성공 시 본문 없는 HTTP 204 응답
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PostMapping(value = COMPLETE, consumes = "application/json")
    ResponseEntity<Void> complete(HttpServletRequest req) throws IOException {
        return redeem(req, TicketPurpose.TICKET_PURPOSE_RESET);
    }

    /**
     * 로그인 ID에 대한 비밀번호 재설정 요청을 접수한다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 계정 존재 여부를 드러내지 않는 HTTP 202 응답
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PostMapping(value = REQUEST, consumes = "application/json")
    ResponseEntity<Void> requestReset(HttpServletRequest req) throws IOException {
        gateway.forGateway(stub)
                .requestPasswordReset(
                        ResetRequest.newBuilder().setLoginId(requireString(body(req).get("loginId"))).build());
        return ResponseEntity.accepted().build();
    }

    /**
     * 현재 사용자의 비밀번호 변경을 세션 자격 증명과 함께 코어에 전달한다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 성공 시 본문 없는 HTTP 204 응답
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PostMapping(value = PASSWORD, consumes = "application/json")
    ResponseEntity<Void> changePassword(HttpServletRequest req) throws IOException {
        var b = body(req);
        session(req)
                .changePassword(
                        PasswordChange.newBuilder()
                                .setCurrentPassword(requireString(b.get("currentPassword")))
                                .setNewPassword(requireString(b.get("newPassword")))
                                .build());
        return ResponseEntity.noContent().build();
    }

    /**
     * 계정 디렉터리에서 노출하는 사용자 기본 정보와 수정용 리비전이다.
     *
     * @param id 대상 리소스 ID
     * @param name 표시 이름
     * @param accountType 학생·교사 등 계정의 유형
     * @param status 대상의 상태 값
     * @param revision 데이터의 변경 버전
     */
    record User(long id, String name, String accountType, String status, long revision, Long resetRequestedAt) {
        /**
         * 코어 응답에서 HTTP로 공개할 사용자 기본 정보 필드를 옮긴다.
         *
         * @param v 코어가 반환한 RPC 응답
         * @return 사용자 기본 정보를 담은 HTTP 응답 모델
         */
        static User of(UserSummary v) {
            return new User(
                    v.getId(), v.getName(), v.getAccountType(), v.getStatus(), v.getRevision(), v.hasResetRequestedAt() ? v.getResetRequestedAt() : null);
        }
    }

    /**
     * 목록 일부와 다음 조회의 시작 위치를 담는다.
     *
     * @param <T> 응답 본문 또는 페이지 항목 타입
     * @param items 현재 페이지의 항목
     * @param nextAfterId 다음 페이지를 요청할 시작 커서. 마지막 페이지이면 null
     */
    record Page<T>(List<T> items, Long nextAfterId) {}

    /**
     * Protobuf 목록 항목을 HTTP 표현으로 바꾸고 다음 커서를 함께 반환한다.
     *
     * @param <T> 응답 본문 또는 페이지 항목 타입
     * @param <R> HTTP에 표시할 페이지 항목 타입
     * @param items 현재 페이지의 항목
     * @param view 코어 항목을 HTTP용 모델로 바꿀 변환 함수
     * @param next 다음 페이지를 요청할 시작 커서. 마지막 페이지이면 null
     * @return 변환된 목록과 다음 커서를 담은 응답
     */
    private static <T, R> ResponseEntity<Page<R>> page(
            List<T> items, Function<T, R> view, Long next) {
        return response(HttpStatus.OK, new Page<>(items.stream().map(view).toList(), next));
    }

    /**
     * 선택한 검색어와 시작 ID를 페이지 요청에 넣는다.
     *
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param search 사용자 목록을 좁힐 검색어
     * @return 설정된 필터만 포함하는 페이지 요청
     */
    private static PageRequest query(Long afterId, String search) {
        var q = PageRequest.newBuilder();
        if (afterId != null) q.setAfterId(afterId);
        if (search != null) q.setQuery(search);
        return q.build();
    }

    /**
     * 대상 ID가 있으면 넣고 생략된 경우 본인 조회용 요청을 만든다.
     *
     * @param userId 대상 사용자 ID. 식별자가 없으면 코어가 세션의 사용자를 선택
     * @return 코어가 해석할 사용자 대상
     */
    private static UserTarget target(Long userId) {
        var q = UserTarget.newBuilder();
        if (userId != null) q.setUserId(userId);
        return q.build();
    }

    /**
     * 대상 사용자와 시작 ID를 함께 담아 계정별 페이지 요청을 만든다.
     *
     * @param userId 대상 사용자 ID
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @return 사용자 및 커서 조건을 담은 요청
     */
    private static UserPageRequest targetPage(Long userId, Long afterId) {
        var q = UserPageRequest.newBuilder();
        if (userId != null) q.setUserId(userId);
        if (afterId != null) q.setAfterId(afterId);
        return q.build();
    }

    /**
     * 경로에서 지정한 계정의 기본 정보를 조회한다.
     *
     * @param userId 대상 사용자 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 계정 유형·상태·리비전을 포함하는 사용자 정보
     */
    @GetMapping({"/me", USER})
    ResponseEntity<User> getUser(
            @PathVariable(required = false) Long userId, HttpServletRequest req) {
        return response(HttpStatus.OK, User.of(session(req).getUser(target(userId))));
    }

    /**
     * 검색어와 ID 커서로 사용자를 조회한다.
     *
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param query 사용자 목록을 좁힐 검색어
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 조건에 맞는 사용자 페이지
     */
    @GetMapping(USERS)
    ResponseEntity<Page<User>> users(
            @RequestParam(required = false) Long afterId,
            @RequestParam(required = false) String query,
            HttpServletRequest req) {
        var v = session(req).listUsers(query(afterId, query));
        return page(v.getItemsList(), User::of, v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    /**
     * 관리자가 확인할 비밀번호 재설정 요청들을 조회한다.
     *
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 비밀번호 재설정을 요청한 사용자 목록과 다음 커서
     */
    @GetMapping(REQUESTS)
    ResponseEntity<Page<User>> resetRequests(
            @RequestParam(required = false) Long afterId, HttpServletRequest req) {
        var v = session(req).listResetRequests(query(afterId, null));
        return page(v.getItemsList(), User::of, v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    /** 검토가 끝난 재설정 요청을 닫는다. 이미 닫힌 요청도 동일하게 처리한다. */
    @DeleteMapping(REQUESTS + "/{userId}")
    ResponseEntity<Void> dismissResetRequest(@PathVariable long userId, HttpServletRequest req) {
        session(req).dismissResetRequest(target(userId));
        return ResponseEntity.noContent().build();
    }

    /**
     * 기대 리비전과 요청한 변경 항목을 사용해 계정 정보를 수정한다.
     *
     * @param userId 대상 사용자 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 수정 후 사용자 정보
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PatchMapping(value = USER, consumes = "application/json")
    ResponseEntity<User> updateUser(@PathVariable long userId, HttpServletRequest req)
            throws IOException {
        var b = body(req);
        var q =
                UserChange.newBuilder()
                        .setUserId(userId)
                        .setExpectedRevision(requireLong(b.get("expectedRevision")));
        if (b.has("name")) q.setName(requireString(b.get("name")));
        if (b.has("status")) q.setStatus(requireString(b.get("status")));
        return response(HttpStatus.OK, User.of(session(req).updateUser(q.build())));
    }

    /**
     * 로그인 세션의 생성·만료 시각과 현재 요청의 세션인지 여부를 담는다.
     *
     * @param id 대상 리소스 ID
     * @param createdAt 객체가 생성된 시각
     * @param expiresAt 유효기간이 끝나는 시각
     * @param current 요청을 보낸 현재 로그인 세션인지 여부
     */
    record SessionView(long id, long createdAt, long expiresAt, boolean current) {}

    /**
     * 현재 사용자의 로그인 세션과 현재 세션 여부를 조회한다.
     *
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 세션 페이지
     */
    @GetMapping(SESSIONS)
    ResponseEntity<Page<SessionView>> sessions(
            @RequestParam(required = false) Long afterId, HttpServletRequest req) {
        var q = SessionPageRequest.newBuilder();
        if (afterId != null) q.setAfterId(afterId);
        var v = session(req).listSessions(q.build());
        return page(
                v.getItemsList(),
                s -> new SessionView(s.getId(), s.getCreatedAt(), s.getExpiresAt(), s.getCurrent()),
                v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    /**
     * 지정한 세션의 로그인을 해제한다.
     *
     * @param sessionId 폐기할 로그인 세션 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @DeleteMapping(SESSIONS + "/{sessionId}")
    ResponseEntity<Void> revokeSession(@PathVariable long sessionId, HttpServletRequest req) {
        session(req).revokeSessions(RevokeRequest.newBuilder().setSessionId(sessionId).build());
        return ResponseEntity.noContent().build();
    }

    /**
     * 관리자가 지정한 사용자에 대한 세션 일괄 폐기를 요청한다.
     *
     * @param userId 대상 사용자 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @DeleteMapping(USER + "/sessions")
    ResponseEntity<Void> revokeAll(@PathVariable long userId, HttpServletRequest req) {
        session(req).revokeSessions(RevokeRequest.newBuilder().setUserId(userId).build());
        return ResponseEntity.noContent().build();
    }

    /**
     * 사용자 화면·시간대·알림 환경설정과 동시 수정 확인용 리비전이다.
     *
     * @param theme 사용자 화면 테마
     * @param language 사용자 언어 설정
     * @param timezone 날짜·시간을 표시할 사용자 시간대
     * @param notifications 일반 알림 수신 여부
     * @param emailNotifications 이메일 알림 수신 여부
     * @param revision 데이터의 변경 버전
     */
    record Settings(
            String theme,
            String language,
            String timezone,
            boolean notifications,
            boolean emailNotifications,
            long revision) {
        /**
         * 코어 응답에서 HTTP로 공개할 사용자 환경설정 필드를 옮긴다.
         *
         * @param v 코어가 반환한 RPC 응답
         * @return 사용자 환경설정을 담은 HTTP 응답 모델
         */
        static Settings of(Preferences v) {
            return new Settings(
                    v.getTheme(),
                    v.getLanguage(),
                    v.getTimezone(),
                    v.getNotifications(),
                    v.getEmailNotifications(),
                    v.getRevision());
        }
    }

    /**
     * 현재 사용자의 환경설정을 조회한다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 현재 환경설정과 리비전
     */
    @GetMapping(PREFS)
    ResponseEntity<Settings> getPrefs(HttpServletRequest req) {
        return response(
                HttpStatus.OK,
                Settings.of(session(req).getPreferences(Empty.getDefaultInstance())));
    }

    /**
     * 요청에 명시한 환경설정만 기대 리비전과 함께 변경한다.
     *
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 변경된 환경설정과 리비전
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PatchMapping(value = PREFS, consumes = "application/json")
    ResponseEntity<Settings> setPrefs(HttpServletRequest req) throws IOException {
        var b = body(req);
        var q = PreferenceChange.newBuilder().setExpectedRevision(requireLong(b.get("expectedRevision")));
        if (b.has("theme")) q.setTheme(requireString(b.get("theme")));
        if (b.has("language")) q.setLanguage(requireString(b.get("language")));
        if (b.has("timezone")) q.setTimezone(requireString(b.get("timezone")));
        if (b.has("notifications")) q.setNotifications(requireBoolean(b.get("notifications")));
        if (b.has("emailNotifications")) q.setEmailNotifications(requireBoolean(b.get("emailNotifications")));
        return response(HttpStatus.OK, Settings.of(session(req).updatePreferences(q.build())));
    }

    /**
     * 계정의 학교 이메일·전화번호·생년월일과 개인정보 리비전이다.
     *
     * @param schoolEmail 계정에 등록된 학교 이메일
     * @param phoneNumber 계정에 등록된 전화번호
     * @param birthDate 계정에 등록된 생년월일
     * @param revision 데이터의 변경 버전
     */
    record Profile(String schoolEmail, String phoneNumber, String birthDate, long revision, String pendingSchoolEmail) {
        /**
         * 코어 응답에서 HTTP로 공개할 개인정보 프로필 필드를 옮긴다.
         *
         * @param v 코어가 반환한 RPC 응답
         * @return 개인정보 프로필을 담은 HTTP 응답 모델
         */
        static Profile of(PrivateProfile v) {
            return new Profile(
                    v.hasSchoolEmail() ? v.getSchoolEmail() : null,
                    v.hasPhoneNumber() ? v.getPhoneNumber() : null,
                    v.hasBirthDate() ? v.getBirthDate() : null,
                    v.getRevision(), v.hasPendingSchoolEmail() ? v.getPendingSchoolEmail() : null);
        }

        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override
        public String toString() {
            return "Profile[redacted]";
        }
    }

    /**
     * 본인 또는 경로로 지정한 사용자의 개인정보를 코어에서 조회한다.
     *
     * @param userId 대상 사용자 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 권한을 확인한 개인정보 프로필
     */
    @GetMapping({"/me" + PRIVATE, USER + PRIVATE})
    ResponseEntity<Profile> getPrivate(
            @PathVariable(required = false) Long userId, HttpServletRequest req) {
        return response(HttpStatus.OK, Profile.of(session(req).getPrivateProfile(target(userId))));
    }

    /**
     * 전달한 개인정보 필드만 수정하며 명시한 null은 해당 필드를 비운다.
     *
     * @param userId 대상 사용자 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 저장된 개인정보와 새 리비전
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PatchMapping(
            value = {"/me" + PRIVATE, USER + PRIVATE},
            consumes = "application/json")
    ResponseEntity<Profile> setPrivate(
            @PathVariable(required = false) Long userId, HttpServletRequest req)
            throws IOException {
        var b = body(req);
        var q = PrivateChange.newBuilder().setExpectedRevision(requireLong(b.get("expectedRevision")));
        if (userId != null) q.setUserId(userId);
        // 값을 생략하면 기존 값을 유지하고 명시한 null만 삭제로 해석한다.
        if (b.has("schoolEmail")) q.setSchoolEmail(nullableText(b, "schoolEmail"));
        if (b.has("phoneNumber")) q.setPhoneNumber(nullableText(b, "phoneNumber"));
        if (b.has("birthDate")) q.setBirthDate(nullableText(b, "birthDate"));
        return response(HttpStatus.OK, Profile.of(session(req).updatePrivateProfile(q.build())));
    }

    /**
     * 역할 또는 권한 항목의 식별 정보, 활성 상태, 소속 서비스와 리비전이다.
     *
     * @param id 대상 리소스 ID
     * @param code 대상을 구분하는 코드
     * @param name 표시 이름
     * @param active 항목의 활성 여부
     * @param system 코어에서 정의한 시스템 항목인지 여부
     * @param serviceId 대상 서비스 ID
     * @param revision 데이터의 변경 버전
     */
    record Entry(
            long id,
            String code,
            String name,
            boolean active,
            boolean system,
            Long serviceId,
            long revision) {
        /**
         * 코어 응답에서 HTTP로 공개할 역할 또는 권한 항목 필드를 옮긴다.
         *
         * @param v 코어가 반환한 RPC 응답
         * @return 역할 또는 권한 항목을 담은 HTTP 응답 모델
         */
        static Entry of(CatalogEntry v) {
            return new Entry(
                    v.getId(),
                    v.getCode(),
                    v.getName(),
                    v.getActive(),
                    v.getSystem(),
                    v.hasServiceId() ? v.getServiceId() : null,
                    v.getRevision());
        }
    }

    /**
     * HTTP 경로의 역할·권한 목록 이름을 코어의 열거값으로 변환한다.
     *
     * @param collection 역할 또는 권한을 선택하는 URL 경로 값
     * @return 조회하거나 수정할 카탈로그 종류
     */
    private static CatalogKind kind(String collection) {
        return switch (collection) {
            case "roles" -> CatalogKind.CATALOG_KIND_ROLE;
            case "permissions" -> CatalogKind.CATALOG_KIND_PERMISSION;
            default -> throw bad();
        };
    }

    /**
     * 역할 또는 권한 목록의 한 페이지를 조회한다.
     *
     * @param collection 역할 또는 권한을 선택하는 URL 경로 값
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 카탈로그 항목과 다음 커서
     */
    @GetMapping(CATALOG)
    ResponseEntity<Page<Entry>> catalog(
            @PathVariable String collection,
            @RequestParam(required = false) Long afterId,
            HttpServletRequest req) {
        var q = CatalogQuery.newBuilder().setKind(kind(collection));
        if (afterId != null) q.setAfterId(afterId);
        return catalogPage(session(req).listCatalog(q.build()));
    }

    /**
     * 서비스 ID로 등록된 권한을 커서 다음부터 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 서비스 권한 항목과 다음 커서
     */
    @GetMapping(SERVICE_PERMISSIONS)
    ResponseEntity<Page<Entry>> servicePermissions(
            @PathVariable long serviceId,
            @RequestParam(required = false) Long afterId,
            HttpServletRequest req) {
        var q = ServicePermissionsQuery.newBuilder().setServiceId(serviceId);
        if (afterId != null) q.setAfterId(afterId);
        return catalogPage(session(req).listServicePermissions(q.build()));
    }

    /**
     * Protobuf 카탈로그 페이지의 항목과 선택적 커서를 HTTP 형식으로 변환한다.
     *
     * @param v 코어가 반환한 RPC 응답
     * @return 역할 또는 권한 목록 페이지
     */
    private static ResponseEntity<Page<Entry>> catalogPage(CatalogPage v) {
        return page(v.getItemsList(), Entry::of, v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    /**
     * 역할·권한 목록에서 단일 항목을 조회한다.
     *
     * @param collection 역할 또는 권한을 선택하는 URL 경로 값
     * @param entryId 역할 또는 권한 항목의 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 대상 항목의 상세 정보
     */
    @GetMapping(ENTRY)
    ResponseEntity<Entry> catalogEntry(
            @PathVariable String collection, @PathVariable long entryId, HttpServletRequest req) {
        return response(
                HttpStatus.OK,
                Entry.of(
                        session(req)
                                .getCatalog(
                                        CatalogTarget.newBuilder()
                                                .setId(entryId)
                                                .setKind(kind(collection))
                                                .build())));
    }

    /**
     * 표시 이름과 코드로 역할 또는 권한 항목을 등록한다.
     *
     * @param collection 역할 또는 권한을 선택하는 URL 경로 값
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 새 카탈로그 항목을 담은 HTTP 201 응답
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PostMapping(value = CATALOG, consumes = "application/json")
    ResponseEntity<Entry> createEntry(@PathVariable String collection, HttpServletRequest req)
            throws IOException {
        var b = body(req);
        var q =
                CatalogChange.newBuilder()
                        .setKind(kind(collection))
                        .setName(requireString(b.get("name")))
                        .setCode(requireString(b.get("code")));
        if (b.has("serviceId")) q.setServiceId(requireLong(b.get("serviceId")));
        if (b.has("active")) q.setActive(requireBoolean(b.get("active")));
        return response(HttpStatus.CREATED, Entry.of(session(req).saveCatalog(q.build())));
    }

    /**
     * 역할·권한 항목의 표시 이름이나 활성 상태를 기대 리비전과 함께 갱신한다.
     *
     * @param collection 역할 또는 권한을 선택하는 URL 경로 값
     * @param entryId 역할 또는 권한 항목의 ID
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 변경된 항목의 정보
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PatchMapping(value = ENTRY, consumes = "application/json")
    ResponseEntity<Entry> updateEntry(
            @PathVariable String collection, @PathVariable long entryId, HttpServletRequest req)
            throws IOException {
        var b = body(req);
        var q =
                CatalogChange.newBuilder()
                        .setId(entryId)
                        .setKind(kind(collection))
                        .setExpectedRevision(requireLong(b.get("expectedRevision")));
        if (b.has("name")) q.setName(requireString(b.get("name")));
        if (b.has("active")) q.setActive(requireBoolean(b.get("active")));
        return response(HttpStatus.OK, Entry.of(session(req).saveCatalog(q.build())));
    }

    /**
     * 특정 역할에 연결된 권한 목록을 조회한다.
     *
     * @param roleId 대상 역할 ID
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 역할에 속하는 권한 페이지
     */
    @GetMapping(LINKS)
    ResponseEntity<Page<Entry>> listLinks(
            @PathVariable long roleId,
            @RequestParam(required = false) Long afterId,
            HttpServletRequest req) {
        var q = RolePageRequest.newBuilder().setRoleId(roleId);
        if (afterId != null) q.setAfterId(afterId);
        var v = session(req).listRolePermissions(q.build());
        return page(v.getItemsList(), Entry::of, v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    /**
     * HTTP 메서드에 따라 역할에 권한을 연결하거나 해제한다.
     *
     * @param roleId 대상 역할 ID
     * @param permissionId 대상 권한 ID
     * @param expectedRevision 호출자가 마지막으로 확인한 리비전
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 변경 후 코어가 돌려준 카탈로그 항목
     */
    @RequestMapping(
            value = LINK,
            method = {RequestMethod.PUT, RequestMethod.DELETE})
    ResponseEntity<Entry> binding(
            @PathVariable long roleId,
            @PathVariable long permissionId,
            @RequestParam long expectedRevision,
            HttpServletRequest req) {
        var q =
                RoleBinding.newBuilder()
                        .setRoleId(roleId)
                        .setPermissionId(permissionId)
                        .setExpectedRevision(expectedRevision)
                        .setAssigned("PUT".equals(req.getMethod()))
                        .build();
        return response(HttpStatus.OK, Entry.of(session(req).bindRolePermission(q)));
    }

    /**
     * 사용자에게 적용되는 개별 권한의 허용·거부 결과, 부여 출처와 유효기간이다.
     *
     * @param id 대상 리소스 ID
     * @param code 대상을 구분하는 코드
     * @param serviceId 대상 서비스 ID
     * @param effect 사용자에게 직접 적용할 권한 효과
     * @param source 권한 효과가 사용자 또는 역할 중 어디에서 부여됐는지 나타내는 값
     * @param expiresAt 유효기간이 끝나는 시각
     */
    record Effective(
            long id, String code, Long serviceId, String effect, String source, Long expiresAt) {}

    /**
     * 사용자에게 적용되는 권한 결과를 커서 단위로 조회한다.
     *
     * @param userId 대상 사용자 ID
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 권한별 적용 결과 페이지
     */
    @GetMapping({"/me/permissions", USER + "/effective-permissions"})
    ResponseEntity<Page<Effective>> effective(
            @PathVariable(required = false) Long userId,
            @RequestParam(required = false) Long afterId,
            HttpServletRequest req) {
        var v = session(req).effectivePermissions(targetPage(userId, afterId));
        return page(
                v.getItemsList(),
                p ->
                        new Effective(
                                p.getId(),
                                p.getCode(),
                                p.hasServiceId() ? p.getServiceId() : null,
                                p.getEffect(),
                                p.getSource(),
                                p.hasExpiresAt() ? p.getExpiresAt() : null),
                v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    /**
     * 계정 변경 사건의 종류, 작업자와 기록 시각을 담는다.
     *
     * @param id 대상 리소스 ID
     * @param eventType 구독·발행하거나 조회하는 이벤트 유형
     * @param actorUserId 행위를 수행한 사용자 ID
     * @param recordedAt 변경 이력을 기록한 시각
     */
    record History(long id, String eventType, Long actorUserId, long recordedAt, String previousStatus, String newStatus, Long revision) {}

    /**
     * 계정을 변경한 사건과 작업자를 조회한다.
     *
     * @param userId 대상 사용자 ID
     * @param afterId 직전 페이지의 마지막 ID 다음부터 조회하는 커서
     * @param req 인증 헤더 또는 본문을 읽을 HTTP 요청
     * @return 사용자 변경 이력 페이지
     */
    @GetMapping({"/me/history", USER + "/history"})
    ResponseEntity<Page<History>> history(
            @PathVariable(required = false) Long userId,
            @RequestParam(required = false) Long afterId,
            HttpServletRequest req) {
        var v = session(req).userHistory(targetPage(userId, afterId));
        return page(
                v.getItemsList(),
                p ->
                        new History(
                                p.getId(),
                                p.getEventType(),
                                p.hasActorUserId() ? p.getActorUserId() : null,
                                p.getRecordedAt(),
                                p.hasPreviousStatus() ? p.getPreviousStatus() : null,
                                p.hasNewStatus() ? p.getNewStatus() : null,
                                p.hasRevision() ? p.getRevision() : null),
                v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> grpcError(StatusRuntimeException e) {
        if (e.getStatus().getCode() == Status.Code.ALREADY_EXISTS
                || e.getStatus().getCode() == Status.Code.FAILED_PRECONDITION)
            return ApiError.response(HttpStatus.CONFLICT, "ACCOUNT_CONFLICT");
        return ApiError.fromGrpc(e, "ACCOUNT_TARGET_NOT_FOUND", "REVISION_CONFLICT");
    }

    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler(MethodArgumentTypeMismatchException.class)
    ResponseEntity<ApiError> invalidParameter() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
