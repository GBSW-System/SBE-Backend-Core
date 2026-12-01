package com.mirukusora26.sbe.access;

import static com.mirukusora26.sbe.web.JsonInput.requireString;
import static org.springframework.http.HttpMethod.POST;

import com.mirukusora26.sbe.grpc.directory.v1.AccountDirectoryGrpc;
import com.mirukusora26.sbe.grpc.directory.v1.BootstrapAccountRequest;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.web.RequestBoundaryFilter;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import jakarta.servlet.http.HttpServletRequest;
import java.io.IOException;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RestController;
import tools.jackson.core.JacksonException;
import tools.jackson.databind.DeserializationFeature;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

/** 로컬 호스트에서만 호출할 수 있고 누적 2회까지만 성공하는 최초 관리자 계정 생성 API를 제공한다. */
@RestController
public class BootstrapAccountController {
    /** 컨텍스트 경로를 제외한 공개 경로. 요청 경계 필터도 이 경로를 인증 예외로 다룬다. */
    public static final String PATH = "/admin/create";
    /** 비밀번호가 담긴 본문을 메모리에 읽어 들일 최대 바이트 수다. */
    private static final int MAX_BODY_BYTES = 16 * 1024;

    /** Rust의 계정 디렉터리 RPC를 호출할 블로킹 스텁이다. */
    private final AccountDirectoryGrpc.AccountDirectoryBlockingStub stub;
    /** 호출마다 게이트웨이 인증과 추적 ID, 제한 시간을 붙인다. */
    private final GatewayRpc gateway;
    /** 요청 본문 JSON을 읽는 매퍼다. */
    private final JsonMapper json;

    /**
     * 공유 gRPC 채널로 스텁을 만들고 호출에 필요한 구성 요소를 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 게이트웨이 인증과 제한 시간을 붙이는 공통 RPC 구성 요소
     * @param json 요청 본문을 읽는 JSON 매퍼
     */
    BootstrapAccountController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = AccountDirectoryGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    /**
     * 이 도메인에서 CSRF 예외와 접근 허용 대상으로 등록할 변경 요청 경로를 돌려준다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        return new RequestMatcher[] {PathPatternRequestMatcher.withDefaults().matcher(POST, PATH)};
    }

    /**
     * 생성된 계정의 식별 정보와 남은 사용 가능 횟수다. 비밀번호는 응답에 포함하지 않는다.
     *
     * @param userId 새 사용자 ID
     * @param loginId 요청한 로그인 ID
     * @param remainingUses 이 API를 더 사용할 수 있는 횟수
     */
    record Created(long userId, String loginId, int remainingUses) {}

    /**
     * 연결의 양끝이 모두 루프백일 때만 로그인 ID·비밀번호·이름으로 활성 관리자 계정을 만든다.
     *
     * @param req 본문을 읽고 연결 주소를 확인할 HTTP 요청
     * @return 생성된 사용자 ID와 남은 횟수를 담은 HTTP 201 응답
     * @throws IOException HTTP 요청 본문을 읽을 수 없는 경우
     */
    @PostMapping(value = PATH, consumes = "application/json")
    ResponseEntity<?> create(HttpServletRequest req) throws IOException {
        // 필터가 먼저 막지만, 경로 설정이 바뀌어도 원격 호출이 통과하지 못하게 한 번 더 확인한다.
        // forward-headers-strategy가 none이므로 X-Forwarded-For 같은 헤더는 신뢰하지 않는다.
        if (!RequestBoundaryFilter.isLoopback(req.getRemoteAddr())
                || !RequestBoundaryFilter.isLoopback(req.getLocalAddr())
                || !RequestBoundaryFilter.isLocalHostName(req.getServerName())) {
            return ApiError.response(HttpStatus.FORBIDDEN, "LOCAL_ONLY");
        }
        var b = body(req);
        var accountType = b.get("accountType");
        var result =
                gateway.forGateway(stub)
                        .createBootstrapAccount(
                                BootstrapAccountRequest.newBuilder()
                                        .setLoginId(requireString(b.get("loginId")))
                                        .setPassword(requireString(b.get("password")))
                                        .setName(requireString(b.get("name")))
                                        .setAccountType(
                                                accountType == null ? "" : requireString(accountType))
                                        .build());
        return ResponseEntity.status(HttpStatus.CREATED)
                .cacheControl(CacheControl.noStore())
                .body(
                        new Created(
                                result.getUserId(),
                                b.get("loginId").stringValue(),
                                result.getRemainingUses()));
    }

    /**
     * 비밀번호가 들어 있는 본문을 크기 제한 안에서 읽어 JSON 객체로 파싱한다. 파싱 오류에는 원문을 싣지 않는다.
     *
     * @param req 본문을 읽을 HTTP 요청
     * @return 검증된 JSON 객체
     * @throws IOException HTTP 요청 본문을 읽을 수 없는 경우
     */
    private ObjectNode body(HttpServletRequest req) throws IOException {
        byte[] bytes = req.getInputStream().readNBytes(MAX_BODY_BYTES + 1);
        if (bytes.length <= MAX_BODY_BYTES) {
            try {
                var node =
                        json.reader()
                                .with(DeserializationFeature.FAIL_ON_TRAILING_TOKENS)
                                .readTree(bytes);
                if (node instanceof ObjectNode object) return object;
            } catch (JacksonException ignored) {
                // 파싱 예외에 들어 있는 원문을 오류 응답이나 로그에 전달하지 않는다.
            }
        }
        throw Status.INVALID_ARGUMENT.asRuntimeException();
    }

    /**
     * Rust의 상태를 공개 HTTP 오류로 바꾼다. 한도 소진은 403, 로그인 ID 중복은 409다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> grpcError(StatusRuntimeException e) {
        return switch (e.getStatus().getCode()) {
            case PERMISSION_DENIED -> ApiError.response(HttpStatus.FORBIDDEN, "BOOTSTRAP_LIMIT_REACHED");
            case ALREADY_EXISTS -> ApiError.response(HttpStatus.CONFLICT, "ACCOUNT_CONFLICT");
            default -> ApiError.fromGrpc(e, "ACCOUNT_TARGET_NOT_FOUND", "REVISION_CONFLICT");
        };
    }
}
