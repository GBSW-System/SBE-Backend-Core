package com.mirukusora26.sbe.bridge;

import com.fasterxml.jackson.annotation.JsonInclude;
import com.fasterxml.jackson.annotation.JsonSetter;
import com.fasterxml.jackson.annotation.Nulls;
import com.mirukusora26.sbe.grpc.bridge.v1.*;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import io.swagger.v3.oas.annotations.media.Schema;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.JsonNode;

import java.util.ArrayList;
import java.util.List;

import static com.mirukusora26.sbe.web.JsonInput.*;
import static org.springframework.http.HttpMethod.*;

/** 관리자 그룹 공유와 교사 위임 명단 조회를 서비스 종류에 관계없이 같은 계약으로 제공한다. */
@RestController
public class DirectoryController {
    private static final String ADMIN = "/admin/directory/groups";
    private static final String TEACHER = ADMIN + "/{groupId}/teachers/{teacherId}";
    private static final String SERVICE = ADMIN + "/{groupId}/services/{serviceId}";
    private static final String MEMBERS = ADMIN + "/{groupId}/members";
    private static final String DELEGATED = "/service-account/delegations/directory";
    private static final String READ = "/service-account/directory/selections/{selectionId}/members";
    private final SchoolBridgeGrpc.SchoolBridgeBlockingStub stub;
    private final GatewayRpc gateway;

    DirectoryController(ManagedChannel channel, GatewayRpc gateway) {
        this.stub = SchoolBridgeGrpc.newBlockingStub(channel);
        this.gateway = gateway;
    }

    /** 경로와 메서드가 정확히 일치하는 요청만 Bearer 인증을 수행하는 Rust로 전달한다. */
    public static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                p.matcher(POST, ADMIN), p.matcher(POST, ADMIN + "/resolve"), p.matcher(PUT, MEMBERS),
                p.matcher(PUT, TEACHER), p.matcher(DELETE, TEACHER), p.matcher(PUT, SERVICE), p.matcher(DELETE, SERVICE),
                p.matcher(POST, DELEGATED + "/groups/search"), p.matcher(POST, DELEGATED + "/groups/{groupId}/members"),
                p.matcher(POST, DELEGATED + "/users/search"), p.matcher(POST, DELEGATED + "/users/resolve"),
                p.matcher(POST, DELEGATED + "/selections/resolve"), p.matcher(POST, DELEGATED + "/my-selections"),
                p.matcher(POST, READ)
        };
    }

    private SchoolBridgeGrpc.SchoolBridgeBlockingStub client(String bearer) {
        return gateway.forSession(stub, bearer);
    }

    private static <T> ResponseEntity<T> ok(T value) {
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(value);
    }

    private static StatusRuntimeException invalid() {
        return Status.INVALID_ARGUMENT.asRuntimeException();
    }

    private static boolean absent(JsonNode value) {
        return value == null || value.isNull();
    }

    /** ID 목록에는 문자열·소수·음수를 허용하지 않는다. 생략 허용 여부는 경로마다 다르다. */
    private static List<Long> ids(JsonNode array, int max, boolean optional) {
        if (optional && absent(array)) return List.of();
        if (array == null || !array.isArray() || array.size() > max) throw invalid();
        var result = new ArrayList<Long>(array.size());
        for (var node : array) {
            long id = requireLong(node);
            if (id <= 0) throw invalid();
            result.add(id);
        }
        return result;
    }

    private static long cursor(JsonNode value) {
        long id = absent(value) ? 0 : requireLong(value);
        if (id < 0) throw invalid();
        return id;
    }

    private static int size(JsonNode value) {
        int limit = absent(value) ? 100 : requireInt(value);
        if (limit < 1 || limit > 500) throw invalid();
        return limit;
    }

    record DirectoryGroupView(long groupId, String kind, String name, long revision) {
        static DirectoryGroupView from(DirectoryGroup g) {
            return new DirectoryGroupView(g.getGroupId(), g.getKind(), g.getName(), g.getRevision());
        }
        @Override public String toString() { return "DirectoryGroupView[redacted]"; }
    }

    record DirectorySourceBody(@Schema(implementation = String.class) JsonNode kind,
                               @Schema(implementation = Long.class) JsonNode sourceId) {}
    record DirectoryCreateBody(@Schema(implementation = String.class) JsonNode name,
                               @Schema(implementation = Long[].class) JsonNode userIds) {
        @Override public String toString() { return "DirectoryCreateBody[redacted]"; }
    }
    record DirectoryReplaceBody(@Schema(implementation = Long.class) JsonNode expectedRevision,
                                @Schema(implementation = Long[].class) JsonNode userIds) {
        @Override public String toString() { return "DirectoryReplaceBody[redacted]"; }
    }
    record DirectoryGrantBody(@Schema(implementation = Long.class) JsonNode expiresAtUnixSeconds) {}

    /** 원본 학급·동아리·학과 ID를 통합 그룹 ID로 변환한다. */
    @PostMapping(ADMIN + "/resolve")
    ResponseEntity<DirectoryGroupView> directorySource(@RequestHeader(value="Authorization", required=false) String bearer,
                                              @RequestBody DirectorySourceBody body) {
        var input = DirectorySource.newBuilder().setKind(requireString(body.kind))
                .setSourceId(requireLong(body.sourceId)).build();
        return ok(DirectoryGroupView.from(client(bearer).resolveDirectoryGroup(input)));
    }

    /** 사용자 지정 그룹을 만든다. 구성원이 없어도 빈 배열을 명시한다. */
    @PostMapping(ADMIN)
    @ResponseStatus(HttpStatus.CREATED)
    ResponseEntity<DirectoryGroupView> directoryCreate(@RequestHeader(value="Authorization", required=false) String bearer,
                                              @RequestBody DirectoryCreateBody body) {
        var input = NewDirectoryGroup.newBuilder().setName(requireString(body.name))
                .addAllUserIds(ids(body.userIds, 5000, false)).build();
        return ResponseEntity.status(HttpStatus.CREATED).cacheControl(CacheControl.noStore())
                .body(DirectoryGroupView.from(client(bearer).createDirectoryGroup(input)));
    }

    /** 사용자 지정 그룹의 구성원 전체를 버전 검사 후 교체한다. */
    @PutMapping(MEMBERS)
    ResponseEntity<DirectoryGroupView> directoryReplace(@RequestHeader(value="Authorization", required=false) String bearer,
                                               @PathVariable long groupId, @RequestBody DirectoryReplaceBody body) {
        var input = DirectoryMembership.newBuilder().setGroupId(groupId)
                .setExpectedRevision(requireLong(body.expectedRevision))
                .addAllUserIds(ids(body.userIds, 5000, false)).build();
        return ok(DirectoryGroupView.from(client(bearer).replaceDirectoryMembers(input)));
    }

    private ResponseEntity<DirectoryGroupView> grant(String bearer, long groupId, DirectoryGrant.Builder input,
                                                      boolean allow, DirectoryGrantBody body) {
        if (body != null && !absent(body.expiresAtUnixSeconds)) {
            input.setExpiresAtUnixSeconds(requireLong(body.expiresAtUnixSeconds));
        }
        var result = client(bearer).setDirectoryGrant(input.setGroupId(groupId).setGranted(allow).build());
        return ok(DirectoryGroupView.from(result));
    }

    @PutMapping(TEACHER)
    ResponseEntity<DirectoryGroupView> directoryShareTeacher(@RequestHeader(value="Authorization", required=false) String bearer,
            @PathVariable long groupId, @PathVariable long teacherId, @RequestBody(required=false) DirectoryGrantBody body) {
        return grant(bearer, groupId, DirectoryGrant.newBuilder().setTeacherId(teacherId), true, body);
    }

    @DeleteMapping(TEACHER)
    ResponseEntity<DirectoryGroupView> directoryRevokeTeacher(@RequestHeader(value="Authorization", required=false) String bearer,
            @PathVariable long groupId, @PathVariable long teacherId) {
        return grant(bearer, groupId, DirectoryGrant.newBuilder().setTeacherId(teacherId), false, null);
    }

    @PutMapping(SERVICE)
    ResponseEntity<DirectoryGroupView> directoryShareService(@RequestHeader(value="Authorization", required=false) String bearer,
            @PathVariable long groupId, @PathVariable long serviceId, @RequestBody(required=false) DirectoryGrantBody body) {
        return grant(bearer, groupId, DirectoryGrant.newBuilder().setServiceId(serviceId), true, body);
    }

    @DeleteMapping(SERVICE)
    ResponseEntity<DirectoryGroupView> directoryRevokeService(@RequestHeader(value="Authorization", required=false) String bearer,
            @PathVariable long groupId, @PathVariable long serviceId) {
        return grant(bearer, groupId, DirectoryGrant.newBuilder().setServiceId(serviceId), false, null);
    }

    /** 원본 위임 토큰·검색어·이름·선택 결과를 MVC 디버그 로그에 출력하지 않는다. */
    record DirectorySearchBody(@Schema(implementation = String.class) JsonNode token,
                               @Schema(implementation = String.class) JsonNode query,
                               @Schema(implementation = String.class) JsonNode kind,
                               @Schema(implementation = Long.class) JsonNode afterId,
                               @Schema(implementation = Integer.class) JsonNode limit) {
        @Override public String toString() { return "DirectorySearchBody[redacted]"; }
        DirectorySearch.Builder request() {
            var input = DirectorySearch.newBuilder().setToken(requireString(token))
                    .setAfterId(cursor(afterId)).setLimit(size(limit));
            if (!absent(query)) input.setQuery(requireString(query));
            if (!absent(kind)) input.setKind(requireString(kind));
            return input;
        }
    }
    record DirectoryIdsBody(@Schema(implementation = String.class) JsonNode token,
                            @Schema(implementation = Long[].class) JsonNode userIds,
                            @Schema(implementation = Long.class) JsonNode afterId,
                            @Schema(implementation = Integer.class) JsonNode limit) {
        @Override public String toString() { return "DirectoryIdsBody[redacted]"; }
    }
    record DirectorySelectionBody(@Schema(implementation = String.class) JsonNode token,
                                  @Schema(implementation = Long[].class) JsonNode groupIds,
                                  @Schema(implementation = Long[].class) JsonNode userIds,
                                  @Schema(implementation = Long[].class) JsonNode excludeUserIds,
                                  @Schema(implementation = String.class) JsonNode mode,
                                  @Schema(implementation = Integer.class) JsonNode limit) {
        @Override public String toString() { return "DirectorySelectionBody[redacted]"; }
    }
    /** 위임 토큰 누락과 명시적 null을 구분해 잘못된 위임이 동기화 요청으로 처리되지 않게 한다. */
    static final class DirectoryReadBody {
        @Schema(implementation = Long.class) public JsonNode afterId;
        @Schema(implementation = Integer.class) public JsonNode limit;
        @JsonSetter(nulls = Nulls.FAIL)
        @Schema(implementation = String.class, description = "교사 조회 시 모든 페이지에 전달하는 groups.teach 위임 토큰. 서비스 동기화 시 생략")
        public JsonNode token;
        @Override public String toString() { return "DirectoryReadBody[redacted]"; }
    }
    record DirectorySelfBody(@Schema(implementation = String.class) JsonNode token) {
        @Override public String toString() { return "DirectorySelfBody[redacted]"; }
    }
    record DirectoryPerson(long userId, String name) {}
    record DirectoryItem(long groupId, String kind, String name) {}
    @JsonInclude(JsonInclude.Include.NON_NULL)
    record DirectoryGroupPage(List<DirectoryItem> items, Long nextAfterId) {
        @Override public String toString() { return "DirectoryGroupPage[redacted]"; }
    }
    @JsonInclude(JsonInclude.Include.NON_NULL)
    record DirectoryPersonPage(List<DirectoryPerson> items, Long nextAfterId, String selectionId) {
        @Override public String toString() { return "DirectoryPersonPage[redacted]"; }
        static DirectoryPersonPage from(DirectoryUsers users) {
            var items = users.getItemsList().stream().map(u -> new DirectoryPerson(u.getUserId(), u.getName())).toList();
            return new DirectoryPersonPage(items, users.hasNextAfterId() ? users.getNextAfterId() : null,
                    users.hasSelectionId() ? users.getSelectionId() : null);
        }
    }
    record DirectorySelectionIds(List<String> selectionIds) {
        @Override public String toString() { return "DirectorySelectionIds[redacted]"; }
    }

    @PostMapping(DELEGATED + "/groups/search")
    ResponseEntity<DirectoryGroupPage> directoryGroups(@RequestHeader(value="Authorization", required=false) String bearer,
                                               @RequestBody DirectorySearchBody body) {
        var page = client(bearer).findDirectoryGroups(body.request().build());
        var items = page.getItemsList().stream()
                .map(g -> new DirectoryItem(g.getGroupId(), g.getKind(), g.getName())).toList();
        return ok(new DirectoryGroupPage(items, page.hasNextAfterId() ? page.getNextAfterId() : null));
    }

    @PostMapping(DELEGATED + "/groups/{groupId}/members")
    ResponseEntity<DirectoryPersonPage> directoryMembers(@RequestHeader(value="Authorization", required=false) String bearer,
                                                @PathVariable long groupId, @RequestBody DirectorySearchBody body) {
        return ok(DirectoryPersonPage.from(client(bearer).findDirectoryUsers(body.request().setGroupId(groupId).build())));
    }

    @PostMapping(DELEGATED + "/users/search")
    ResponseEntity<DirectoryPersonPage> directoryUsers(@RequestHeader(value="Authorization", required=false) String bearer,
                                              @RequestBody DirectorySearchBody body) {
        return ok(DirectoryPersonPage.from(client(bearer).findDirectoryUsers(body.request().build())));
    }

    @PostMapping(DELEGATED + "/users/resolve")
    ResponseEntity<DirectoryPersonPage> directoryResolve(@RequestHeader(value="Authorization", required=false) String bearer,
                                                @RequestBody DirectoryIdsBody body) {
        var input = DirectoryIds.newBuilder().setToken(requireString(body.token))
                .addAllUserIds(ids(body.userIds, 500, false)).setAfterId(cursor(body.afterId)).setLimit(size(body.limit));
        return ok(DirectoryPersonPage.from(client(bearer).resolveDirectoryUsers(input.build())));
    }

    /** 처음 한 번만 교사 위임을 받아 명단을 생성한다. 후속 페이지는 selectionId로 요청한다. */
    @PostMapping(DELEGATED + "/selections/resolve")
    ResponseEntity<DirectoryPersonPage> directorySelect(@RequestHeader(value="Authorization", required=false) String bearer,
                                               @RequestBody DirectorySelectionBody body) {
        var input = DirectorySelection.newBuilder().setToken(requireString(body.token)).setMode(requireString(body.mode))
                .addAllGroupIds(ids(body.groupIds, 100, true)).addAllUserIds(ids(body.userIds, 500, true))
                .addAllExcludeUserIds(ids(body.excludeUserIds, 500, true)).setLimit(size(body.limit)).build();
        return ok(DirectoryPersonPage.from(client(bearer).createDirectorySelection(input)));
    }

    @PostMapping(READ)
    ResponseEntity<DirectoryPersonPage> directoryRead(@RequestHeader(value="Authorization", required=false) String bearer,
            @PathVariable String selectionId, @RequestBody DirectoryReadBody body) {
        var input = DirectoryRead.newBuilder().setSelectionId(selectionId)
                .setAfterId(cursor(body.afterId)).setLimit(size(body.limit));
        if (body.token != null) input.setToken(requireString(body.token));
        return ok(DirectoryPersonPage.from(client(bearer).readDirectorySelection(input.build())));
    }

    @PostMapping(DELEGATED + "/my-selections")
    ResponseEntity<DirectorySelectionIds> directoryMine(@RequestHeader(value="Authorization", required=false) String bearer,
                                               @RequestBody DirectorySelfBody body) {
        var input = DirectorySelf.newBuilder().setToken(requireString(body.token)).build();
        return ok(new DirectorySelectionIds(client(bearer).myDirectorySelections(input).getSelectionIdsList()));
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> error(StatusRuntimeException e) {
        return ApiError.fromGrpc(e, "RESOURCE_NOT_FOUND", "DIRECTORY_REVISION_CONFLICT");
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> malformed() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
