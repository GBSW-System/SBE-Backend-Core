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

@RestController
public class AccountDirectoryController {
    private static final String USERS = "/admin/users", USER = USERS + "/{userId}";
    private static final String INVITE = USER + "/invitations", RESET = USER + "/password-resets";
    private static final String ACTIVATE = "/auth/activate",
            COMPLETE = "/auth/password-reset/complete",
            REQUEST = "/auth/password-reset/requests",
            REQUESTS = "/admin/password-reset/requests",
            PASSWORD = "/me/password";
    private static final String PRIVATE = "/private-profile",
            PREFS = "/me/preferences",
            SESSIONS = "/me/sessions";
    private static final String CATALOG = "/admin/{collection:roles|permissions}",
            ENTRY = CATALOG + "/{entryId}";
    private static final String SERVICE_PERMISSIONS = "/admin/services/{serviceId}/permissions";
    private static final String LINKS = "/admin/roles/{roleId}/permissions",
            LINK = LINKS + "/{permissionId}";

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

    public static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
            p.matcher(POST, INVITE),
            p.matcher(POST, RESET),
            p.matcher(POST, ACTIVATE),
            p.matcher(POST, COMPLETE),
            p.matcher(POST, REQUEST),
            p.matcher(POST, PASSWORD),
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

    private final AccountDirectoryGrpc.AccountDirectoryBlockingStub stub;
    private final GatewayRpc gateway;
    private final JsonMapper json;

    AccountDirectoryController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = AccountDirectoryGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    private AccountDirectoryGrpc.AccountDirectoryBlockingStub session(HttpServletRequest req) {
        return gateway.forSession(stub, req.getHeader("Authorization"));
    }

    // 인증·개인정보 본문은 MVC 디버그 로그로 전달하지 않고, 크기를 제한한 뒤 직접 파싱한다.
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

    private static StatusRuntimeException bad() {
        return Status.INVALID_ARGUMENT.asRuntimeException();
    }

    private static String nullableText(ObjectNode b, String key) {
        return b.get(key).isNull() ? "" : requireString(b.get(key));
    }

    private static <T> ResponseEntity<T> response(HttpStatus status, T value) {
        return ResponseEntity.status(status).cacheControl(CacheControl.noStore()).body(value);
    }

    record Ticket(String token, long expiresAt) {
        @Override
        public String toString() {
            return "Ticket[redacted]";
        }
    }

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

    @PostMapping(value = ACTIVATE, consumes = "application/json")
    ResponseEntity<Void> activate(HttpServletRequest req) throws IOException {
        return redeem(req, TicketPurpose.TICKET_PURPOSE_INVITE);
    }

    @PostMapping(value = COMPLETE, consumes = "application/json")
    ResponseEntity<Void> complete(HttpServletRequest req) throws IOException {
        return redeem(req, TicketPurpose.TICKET_PURPOSE_RESET);
    }

    @PostMapping(value = REQUEST, consumes = "application/json")
    ResponseEntity<Void> requestReset(HttpServletRequest req) throws IOException {
        gateway.forGateway(stub)
                .requestPasswordReset(
                        ResetRequest.newBuilder().setLoginId(requireString(body(req).get("loginId"))).build());
        return ResponseEntity.accepted().build();
    }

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

    record User(long id, String name, String accountType, String status, long revision) {
        static User of(UserSummary v) {
            return new User(
                    v.getId(), v.getName(), v.getAccountType(), v.getStatus(), v.getRevision());
        }
    }

    record Page<T>(List<T> items, Long nextAfterId) {}

    private static <T, R> ResponseEntity<Page<R>> page(
            List<T> items, Function<T, R> view, Long next) {
        return response(HttpStatus.OK, new Page<>(items.stream().map(view).toList(), next));
    }

    private static PageRequest query(Long afterId, String search) {
        var q = PageRequest.newBuilder();
        if (afterId != null) q.setAfterId(afterId);
        if (search != null) q.setQuery(search);
        return q.build();
    }

    private static UserTarget target(Long userId) {
        var q = UserTarget.newBuilder();
        if (userId != null) q.setUserId(userId);
        return q.build();
    }

    private static UserPageRequest targetPage(Long userId, Long afterId) {
        var q = UserPageRequest.newBuilder();
        if (userId != null) q.setUserId(userId);
        if (afterId != null) q.setAfterId(afterId);
        return q.build();
    }

    @GetMapping({"/me", USER})
    ResponseEntity<User> getUser(
            @PathVariable(required = false) Long userId, HttpServletRequest req) {
        return response(HttpStatus.OK, User.of(session(req).getUser(target(userId))));
    }

    @GetMapping(USERS)
    ResponseEntity<Page<User>> users(
            @RequestParam(required = false) Long afterId,
            @RequestParam(required = false) String query,
            HttpServletRequest req) {
        var v = session(req).listUsers(query(afterId, query));
        return page(v.getItemsList(), User::of, v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    @GetMapping(REQUESTS)
    ResponseEntity<Page<User>> resetRequests(
            @RequestParam(required = false) Long afterId, HttpServletRequest req) {
        var v = session(req).listResetRequests(query(afterId, null));
        return page(v.getItemsList(), User::of, v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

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

    record SessionView(long id, long createdAt, long expiresAt, boolean current) {}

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

    @DeleteMapping(SESSIONS + "/{sessionId}")
    ResponseEntity<Void> revokeSession(@PathVariable long sessionId, HttpServletRequest req) {
        session(req).revokeSessions(RevokeRequest.newBuilder().setSessionId(sessionId).build());
        return ResponseEntity.noContent().build();
    }

    @DeleteMapping(USER + "/sessions")
    ResponseEntity<Void> revokeAll(@PathVariable long userId, HttpServletRequest req) {
        session(req).revokeSessions(RevokeRequest.newBuilder().setUserId(userId).build());
        return ResponseEntity.noContent().build();
    }

    record Settings(
            String theme,
            String language,
            String timezone,
            boolean notifications,
            boolean emailNotifications,
            long revision) {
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

    @GetMapping(PREFS)
    ResponseEntity<Settings> getPrefs(HttpServletRequest req) {
        return response(
                HttpStatus.OK,
                Settings.of(session(req).getPreferences(Empty.getDefaultInstance())));
    }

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

    record Profile(String schoolEmail, String phoneNumber, String birthDate, long revision) {
        static Profile of(PrivateProfile v) {
            return new Profile(
                    v.hasSchoolEmail() ? v.getSchoolEmail() : null,
                    v.hasPhoneNumber() ? v.getPhoneNumber() : null,
                    v.hasBirthDate() ? v.getBirthDate() : null,
                    v.getRevision());
        }

        @Override
        public String toString() {
            return "Profile[redacted]";
        }
    }

    @GetMapping({"/me" + PRIVATE, USER + PRIVATE})
    ResponseEntity<Profile> getPrivate(
            @PathVariable(required = false) Long userId, HttpServletRequest req) {
        return response(HttpStatus.OK, Profile.of(session(req).getPrivateProfile(target(userId))));
    }

    @PatchMapping(
            value = {"/me" + PRIVATE, USER + PRIVATE},
            consumes = "application/json")
    ResponseEntity<Profile> setPrivate(
            @PathVariable(required = false) Long userId, HttpServletRequest req)
            throws IOException {
        var b = body(req);
        var q = PrivateChange.newBuilder().setExpectedRevision(requireLong(b.get("expectedRevision")));
        if (userId != null) q.setUserId(userId);
        if (b.has("schoolEmail")) q.setSchoolEmail(nullableText(b, "schoolEmail"));
        if (b.has("phoneNumber")) q.setPhoneNumber(nullableText(b, "phoneNumber"));
        if (b.has("birthDate")) q.setBirthDate(nullableText(b, "birthDate"));
        return response(HttpStatus.OK, Profile.of(session(req).updatePrivateProfile(q.build())));
    }

    record Entry(
            long id,
            String code,
            String name,
            boolean active,
            boolean system,
            Long serviceId,
            long revision) {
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

    private static CatalogKind kind(String collection) {
        return switch (collection) {
            case "roles" -> CatalogKind.CATALOG_KIND_ROLE;
            case "permissions" -> CatalogKind.CATALOG_KIND_PERMISSION;
            default -> throw bad();
        };
    }

    @GetMapping(CATALOG)
    ResponseEntity<Page<Entry>> catalog(
            @PathVariable String collection,
            @RequestParam(required = false) Long afterId,
            HttpServletRequest req) {
        var q = CatalogQuery.newBuilder().setKind(kind(collection));
        if (afterId != null) q.setAfterId(afterId);
        return catalogPage(session(req).listCatalog(q.build()));
    }

    @GetMapping(SERVICE_PERMISSIONS)
    ResponseEntity<Page<Entry>> servicePermissions(
            @PathVariable long serviceId,
            @RequestParam(required = false) Long afterId,
            HttpServletRequest req) {
        var q = ServicePermissionsQuery.newBuilder().setServiceId(serviceId);
        if (afterId != null) q.setAfterId(afterId);
        return catalogPage(session(req).listServicePermissions(q.build()));
    }

    private static ResponseEntity<Page<Entry>> catalogPage(CatalogPage v) {
        return page(v.getItemsList(), Entry::of, v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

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

    record Effective(
            long id, String code, Long serviceId, String effect, String source, Long expiresAt) {}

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

    record History(long id, String eventType, Long actorUserId, long recordedAt) {}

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
                                p.getRecordedAt()),
                v.hasNextAfterId() ? v.getNextAfterId() : null);
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> grpcError(StatusRuntimeException e) {
        if (e.getStatus().getCode() == Status.Code.ALREADY_EXISTS
                || e.getStatus().getCode() == Status.Code.FAILED_PRECONDITION)
            return ApiError.response(HttpStatus.CONFLICT, "ACCOUNT_CONFLICT");
        return ApiError.fromGrpc(e, "ACCOUNT_TARGET_NOT_FOUND", "REVISION_CONFLICT");
    }

    @ExceptionHandler(MethodArgumentTypeMismatchException.class)
    ResponseEntity<ApiError> invalidParameter() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
