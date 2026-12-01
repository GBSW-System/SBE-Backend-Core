package com.mirukusora26.sbe.chat;

import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.chat.v1.AiFolder;
import com.mirukusora26.sbe.grpc.chat.v1.AiFolderPageRequest;
import com.mirukusora26.sbe.grpc.chat.v1.AiRoomRequest;
import com.mirukusora26.sbe.grpc.chat.v1.AiTurnTarget;
import com.mirukusora26.sbe.grpc.chat.v1.ChatGrpc;
import com.mirukusora26.sbe.grpc.chat.v1.CreateAiFolderRequest;
import com.mirukusora26.sbe.grpc.chat.v1.DirectRequest;
import com.mirukusora26.sbe.grpc.chat.v1.FinishAiTurnRequest;
import com.mirukusora26.sbe.grpc.chat.v1.GroupRequest;
import com.mirukusora26.sbe.grpc.chat.v1.Member;
import com.mirukusora26.sbe.grpc.chat.v1.MemberPageRequest;
import com.mirukusora26.sbe.grpc.chat.v1.MemberRequest;
import com.mirukusora26.sbe.grpc.chat.v1.Message;
import com.mirukusora26.sbe.grpc.chat.v1.MessagePageRequest;
import com.mirukusora26.sbe.grpc.chat.v1.Room;
import com.mirukusora26.sbe.grpc.chat.v1.RoomPage;
import com.mirukusora26.sbe.grpc.chat.v1.RoomPageRequest;
import com.mirukusora26.sbe.grpc.chat.v1.SendMessageRequest;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.web.RequestIdFilter;
import io.grpc.ManagedChannel;
import io.grpc.Metadata;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import io.swagger.v3.oas.annotations.enums.SecuritySchemeType;
import io.swagger.v3.oas.annotations.Parameter;
import io.swagger.v3.oas.annotations.enums.ParameterIn;
import io.swagger.v3.oas.annotations.media.Content;
import io.swagger.v3.oas.annotations.media.Schema;
import io.swagger.v3.oas.annotations.responses.ApiResponse;
import io.swagger.v3.oas.annotations.security.SecurityRequirement;
import io.swagger.v3.oas.annotations.security.SecurityScheme;
import jakarta.servlet.http.HttpServletRequest;
import java.util.ArrayList;
import java.util.List;
import java.util.regex.Pattern;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.DeleteMapping;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.PutMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.RestController;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;

import static org.springframework.http.HttpMethod.DELETE;
import static org.springframework.http.HttpMethod.GET;
import static org.springframework.http.HttpMethod.POST;
import static org.springframework.http.HttpMethod.PUT;

/** HTTP 요청을 코어 채팅 RPC로 전달하고, AI 방에서만 외부 모델을 호출한다. */
@RestController
@SecurityScheme(name = "userSession", type = SecuritySchemeType.HTTP, scheme = "bearer")
@SecurityRequirement(name = "userSession")
public class ChatController {
    private static final String ROOMS = "/chat/rooms";
    private static final String DIRECT = ROOMS + "/direct";
    private static final String GLOBAL = ROOMS + "/global";
    private static final String GROUP = ROOMS + "/groups";
    private static final String AI = ROOMS + "/ai";
    private static final String AI_FOLDERS = "/chat/ai-folders";
    private static final String AI_SESSIONS = AI_FOLDERS + "/{folderId}/sessions";
    private static final String MEMBERS = ROOMS + "/{roomId}/members";
    private static final String MEMBER = MEMBERS + "/{userId}";
    private static final String MESSAGES = ROOMS + "/{roomId}/messages";
    private static final String AI_TURNS = ROOMS + "/{roomId}/ai-turns";
    private static final String SERVICE_TOKEN_HEADER = "X-SBE-Service-Token";
    private static final Pattern SERVICE_TOKEN_FORMAT = Pattern.compile("[A-Za-z0-9_-]{1,512}");
    private static final Metadata.Key<String> CHAT_ERROR =
            Metadata.Key.of("x-sbe-chat-error", Metadata.ASCII_STRING_MARSHALLER);

    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
                paths.matcher(GET, ROOMS), paths.matcher(GET, GLOBAL),
                paths.matcher(GET, MEMBERS), paths.matcher(GET, MESSAGES),
                paths.matcher(GET, AI_FOLDERS), paths.matcher(GET, AI_SESSIONS)
        };
    }

    public static RequestMatcher[] writeMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
                paths.matcher(POST, DIRECT), paths.matcher(POST, GROUP), paths.matcher(POST, AI),
                paths.matcher(PUT, MEMBER), paths.matcher(DELETE, MEMBER),
                paths.matcher(POST, MESSAGES), paths.matcher(POST, AI_TURNS),
                paths.matcher(POST, AI_FOLDERS), paths.matcher(POST, AI_SESSIONS)
        };
    }

    private final ChatGrpc.ChatBlockingStub stub;
    private final GatewayRpc gateway;
    private final AiChatProvider ai;
    private final boolean aiEnabled;

    ChatController(ManagedChannel channel, GatewayRpc gateway, AiChatProvider ai,
                   @Value("${SBE_AI_CHAT_ENABLED:false}") boolean aiEnabled) {
        this.stub = ChatGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.ai = ai;
        this.aiEnabled = aiEnabled;
    }

    private ChatGrpc.ChatBlockingStub session(HttpServletRequest request) {
        return gateway.forSession(stub, request.getHeader("Authorization"));
    }

    private ChatGrpc.ChatBlockingStub writer(HttpServletRequest request, String serviceToken) {
        return gateway.forServiceUser(stub, request.getHeader("Authorization"), serviceToken);
    }

    /** 서비스 토큰 헤더는 하나만 허용한다. 토큰 원문은 오류에 포함하지 않는다. */
    private static String serviceToken(HttpServletRequest request) {
        var values = request.getHeaders(SERVICE_TOKEN_HEADER);
        if (!values.hasMoreElements()) throw new InvalidServiceHeader("SERVICE_TOKEN_REQUIRED");
        String token = values.nextElement();
        if (values.hasMoreElements() || !SERVICE_TOKEN_FORMAT.matcher(token).matches()) {
            throw new InvalidServiceHeader("SERVICE_TOKEN_INVALID");
        }
        return token;
    }

    record DirectBody(Long userId) {}
    record GroupBody(String title, List<Long> memberIds) {}
    record AiRoomBody(String title) {}
    record AiFolderBody(String title) {}
    record MessageBody(String content) {
        @Override public String toString() { return "MessageBody[redacted]"; }
    }
    record AiTurnBody(String content, Boolean allowExternalProcessing) {
        @Override public String toString() { return "AiTurnBody[redacted]"; }
    }

    record RoomView(long id, String kind, String title, Long ownerId, long createdAtUnixSeconds,
                    Long aiFolderId) {
        static RoomView from(Room room) {
            String kind = switch (room.getKind()) {
                case ROOM_KIND_DIRECT -> "DIRECT";
                case ROOM_KIND_GLOBAL -> "GLOBAL";
                case ROOM_KIND_GROUP -> "GROUP";
                case ROOM_KIND_AI -> "AI";
                default -> throw Status.INTERNAL.asRuntimeException();
            };
            return new RoomView(room.getId(), kind, room.getTitle(),
                    room.hasOwnerId() ? room.getOwnerId() : null, room.getCreatedAtUnixSeconds(),
                    room.hasAiFolderId() ? room.getAiFolderId() : null);
        }
    }

    record AiFolderView(long id, String title, long createdAtUnixSeconds) {
        static AiFolderView from(AiFolder folder) {
            return new AiFolderView(folder.getId(), folder.getTitle(), folder.getCreatedAtUnixSeconds());
        }
    }

    record MemberView(long userId, boolean owner) {
        static MemberView from(Member member) {
            return new MemberView(member.getUserId(), member.getOwner());
        }
    }

    record MessageView(long id, long roomId, Long senderUserId, String author, String content,
                       long createdAtUnixSeconds) {
        static MessageView from(Message message) {
            String author = switch (message.getAuthor()) {
                case MESSAGE_AUTHOR_USER -> "USER";
                case MESSAGE_AUTHOR_ASSISTANT -> "ASSISTANT";
                default -> throw Status.INTERNAL.asRuntimeException();
            };
            return new MessageView(message.getId(), message.getRoomId(),
                    message.hasSenderUserId() ? message.getSenderUserId() : null,
                    author, message.getContent(), message.getCreatedAtUnixSeconds());
        }

        @Override public String toString() { return "MessageView[id=" + id + ", author=" + author + "]"; }
    }

    record RoomList(List<RoomView> rooms, Long nextBeforeId) {
        static RoomList from(RoomPage page) {
            return new RoomList(page.getRoomsList().stream().map(RoomView::from).toList(),
                    page.hasNextBeforeId() ? page.getNextBeforeId() : null);
        }
    }
    record AiFolderList(List<AiFolderView> folders, Long nextBeforeId) {}
    record MemberList(List<MemberView> members, Long nextAfterUserId) {}
    record MessageList(List<MessageView> messages, Long nextBeforeId, Long nextAfterId) {}
    record AiTurnView(MessageView userMessage, MessageView assistantMessage) {}

    @GetMapping(ROOMS)
    ResponseEntity<RoomList> rooms(@RequestParam(required = false) Long beforeId,
                                   @RequestParam(required = false) Integer limit, HttpServletRequest request) {
        var page = session(request).listRooms(pageRequest(beforeId, limit));
        return response(HttpStatus.OK, RoomList.from(page));
    }

    @GetMapping(GLOBAL)
    ResponseEntity<RoomView> global(HttpServletRequest request) {
        return response(HttpStatus.OK, RoomView.from(session(request).getGlobal(Empty.getDefaultInstance())));
    }

    @PostMapping(value = DIRECT, consumes = "application/json")
    ResponseEntity<RoomView> direct(@RequestBody DirectBody body, HttpServletRequest request) {
        if (body.userId() == null) throw invalid();
        var room = session(request).openDirect(DirectRequest.newBuilder().setUserId(body.userId()).build());
        return response(HttpStatus.OK, RoomView.from(room));
    }

    @PostMapping(value = GROUP, consumes = "application/json")
    ResponseEntity<RoomView> group(@RequestBody GroupBody body, HttpServletRequest request) {
        if (body.title() == null) throw invalid();
        var input = GroupRequest.newBuilder().setTitle(body.title());
        if (body.memberIds() != null) {
            for (Long userId : body.memberIds()) {
                if (userId == null) throw invalid();
                input.addMemberIds(userId);
            }
        }
        return response(HttpStatus.CREATED, RoomView.from(session(request).createGroup(input.build())));
    }

    @PostMapping(value = AI, consumes = "application/json")
    ResponseEntity<RoomView> aiRoom(@RequestBody AiRoomBody body, HttpServletRequest request) {
        return openAiSession(request, body, null);
    }

    @GetMapping(AI_FOLDERS)
    ResponseEntity<AiFolderList> folders(@RequestParam(required = false) Long beforeId,
                                          @RequestParam(required = false) Integer limit,
                                          HttpServletRequest request) {
        var page = session(request).listAiFolders(pageRequest(beforeId, limit));
        return response(HttpStatus.OK, new AiFolderList(
                page.getFoldersList().stream().map(AiFolderView::from).toList(),
                page.hasNextBeforeId() ? page.getNextBeforeId() : null));
    }

    @PostMapping(value = AI_FOLDERS, consumes = "application/json")
    ResponseEntity<AiFolderView> createFolder(@RequestBody AiFolderBody body, HttpServletRequest request) {
        var client = session(request);
        requireAiEnabled();
        if (body.title() == null) throw invalid();
        var folder = client.createAiFolder(CreateAiFolderRequest.newBuilder().setTitle(body.title()).build());
        return response(HttpStatus.CREATED, AiFolderView.from(folder));
    }

    @GetMapping(AI_SESSIONS)
    ResponseEntity<RoomList> folderSessions(@PathVariable long folderId,
                                            @RequestParam(required = false) Long beforeId,
                                            @RequestParam(required = false) Integer limit,
                                            HttpServletRequest request) {
        var input = AiFolderPageRequest.newBuilder().setFolderId(folderId);
        if (beforeId != null) input.setBeforeId(beforeId);
        if (limit != null) input.setLimit(limit);
        var page = session(request).listAiFolderSessions(input.build());
        return response(HttpStatus.OK, RoomList.from(page));
    }

    @PostMapping(value = AI_SESSIONS, consumes = "application/json")
    ResponseEntity<RoomView> createFolderSession(@PathVariable long folderId, @RequestBody AiRoomBody body,
                                                   HttpServletRequest request) {
        return openAiSession(request, body, folderId);
    }

    private ResponseEntity<RoomView> openAiSession(HttpServletRequest request, AiRoomBody body, Long folderId) {
        var client = session(request);
        requireAiEnabled();
        var input = AiRoomRequest.newBuilder().setTitle(body.title() == null ? "" : body.title());
        if (folderId != null) input.setFolderId(folderId);
        var room = client.createAi(input.build());
        return response(HttpStatus.CREATED, RoomView.from(room));
    }

    @GetMapping(MEMBERS)
    ResponseEntity<MemberList> members(@PathVariable long roomId,
                                       @RequestParam(required = false) Long afterUserId,
                                       @RequestParam(required = false) Integer limit, HttpServletRequest request) {
        var input = MemberPageRequest.newBuilder().setRoomId(roomId);
        if (afterUserId != null) input.setAfterUserId(afterUserId);
        if (limit != null) input.setLimit(limit);
        var page = session(request).listMembers(input.build());
        return response(HttpStatus.OK, new MemberList(page.getMembersList().stream().map(MemberView::from).toList(),
                page.hasNextAfterUserId() ? page.getNextAfterUserId() : null));
    }

    @PutMapping(MEMBER)
    ResponseEntity<Void> addMember(@PathVariable long roomId, @PathVariable long userId, HttpServletRequest request) {
        session(request).addMember(member(roomId, userId));
        return ResponseEntity.noContent().cacheControl(CacheControl.noStore()).build();
    }

    @DeleteMapping(MEMBER)
    ResponseEntity<Void> removeMember(@PathVariable long roomId, @PathVariable long userId,
                                      HttpServletRequest request) {
        session(request).removeMember(member(roomId, userId));
        return ResponseEntity.noContent().cacheControl(CacheControl.noStore()).build();
    }

    @GetMapping(MESSAGES)
    ResponseEntity<MessageList> messages(@PathVariable long roomId,
                                         @RequestParam(required = false) Long beforeId,
                                         @RequestParam(required = false) Long afterId,
                                         @RequestParam(required = false) Integer limit, HttpServletRequest request) {
        var input = MessagePageRequest.newBuilder().setRoomId(roomId);
        if (beforeId != null) input.setBeforeId(beforeId);
        if (afterId != null) input.setAfterId(afterId);
        if (limit != null) input.setLimit(limit);
        var page = session(request).listMessages(input.build());
        return response(HttpStatus.OK, new MessageList(page.getMessagesList().stream().map(MessageView::from).toList(),
                page.hasNextBeforeId() ? page.getNextBeforeId() : null,
                page.hasNextAfterId() ? page.getNextAfterId() : null));
    }

    @PostMapping(value = MESSAGES, consumes = "application/json")
    ResponseEntity<MessageView> send(@PathVariable long roomId, @RequestBody MessageBody body,
                                     HttpServletRequest request) {
        var saved = session(request).sendMessage(message(roomId, body.content()));
        return response(HttpStatus.CREATED, MessageView.from(saved));
    }

    /** 같은 AI 방에서 응답이 섞이지 않도록 DB에 요청을 예약하고, 성공한 질문과 답변만 저장한다. */
    @PostMapping(value = AI_TURNS, consumes = "application/json")
    @Parameter(in = ParameterIn.HEADER, name = SERVICE_TOKEN_HEADER, required = true,
            description = "chat.send scope를 부여받은 서브 백엔드 서비스 토큰")
    @ApiResponse(responseCode = "201", description = "저장된 질문과 AI 답변",
            content = @Content(mediaType = "application/json", schema = @Schema(implementation = AiTurnView.class)))
    ResponseEntity<?> aiTurn(@PathVariable long roomId, @RequestBody AiTurnBody body,
                              HttpServletRequest request) {
        String serviceToken = serviceToken(request);
        var startClient = writer(request, serviceToken);
        requireAiEnabled();
        if (!Boolean.TRUE.equals(body.allowExternalProcessing())) {
            return error(HttpStatus.BAD_REQUEST, "AI_EXTERNAL_PROCESSING_CONFIRMATION_REQUIRED");
        }

        var turn = startClient.beginAiTurn(message(roomId, body.content()));
        boolean stored = false;
        try {
            var turns = new ArrayList<AiChatProvider.Turn>(turn.getHistoryCount() + 1);
            for (Message previous : turn.getHistoryList()) {
                String role = switch (previous.getAuthor()) {
                    case MESSAGE_AUTHOR_ASSISTANT -> "assistant";
                    case MESSAGE_AUTHOR_USER -> "user";
                    default -> throw Status.INTERNAL.asRuntimeException();
                };
                turns.add(new AiChatProvider.Turn(role, previous.getContent()));
            }
            turns.add(new AiChatProvider.Turn("user", turn.getPrompt()));
            String reply = ai.reply(turns);

            // 응답 생성 중에 첫 RPC의 기한이 지나므로 쓰기 호출에 새 기한을 부여한다.
            var result = writer(request, serviceToken).finishAiTurn(FinishAiTurnRequest.newBuilder()
                    .setRoomId(roomId).setToken(turn.getToken()).setReply(reply).build());
            stored = true;
            return response(HttpStatus.CREATED, new AiTurnView(MessageView.from(result.getUserMessage()),
                    MessageView.from(result.getAssistantMessage())));
        } finally {
            if (!stored) {
                try {
                    writer(request, serviceToken).cancelAiTurn(AiTurnTarget.newBuilder().setRoomId(roomId)
                            .setToken(turn.getToken()).build());
                } catch (StatusRuntimeException ignored) {
                    // 세션이나 코어를 사용할 수 없으면 예약은 PostgreSQL에서 만료된다.
                }
            }
        }
    }

    private void requireAiEnabled() {
        if (!aiEnabled || !ai.isConfigured()) {
            throw new AiUnavailable();
        }
    }

    private static final class AiUnavailable extends RuntimeException {}

    private static final class InvalidServiceHeader extends RuntimeException {
        InvalidServiceHeader(String code) { super(code); }
    }

    @ExceptionHandler(InvalidServiceHeader.class)
    ResponseEntity<ApiError> invalidServiceHeader(InvalidServiceHeader failure) {
        return error(HttpStatus.UNAUTHORIZED, failure.getMessage());
    }

    @ExceptionHandler(AiUnavailable.class)
    ResponseEntity<ApiError> aiUnavailable() {
        return error(HttpStatus.SERVICE_UNAVAILABLE, "AI_CHAT_UNAVAILABLE");
    }

    @ExceptionHandler(AiChatProvider.Failure.class)
    ResponseEntity<ApiError> aiFailure(AiChatProvider.Failure failure) {
        return switch (failure.reason()) {
            case NOT_CONFIGURED -> aiUnavailable();
            case BUSY -> error(HttpStatus.TOO_MANY_REQUESTS, "AI_PROVIDER_BUSY");
            case TIMEOUT -> error(HttpStatus.GATEWAY_TIMEOUT, "AI_PROVIDER_TIMEOUT");
            case UPSTREAM -> error(HttpStatus.BAD_GATEWAY, "AI_PROVIDER_ERROR");
            case BLOCKED -> error(HttpStatus.UNPROCESSABLE_CONTENT, "AI_CONTENT_BLOCKED");
            case INVALID_INPUT -> error(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
        };
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> rpcFailure(StatusRuntimeException failure) {
        var trailers = failure.getTrailers();
        String code = trailers == null ? null : trailers.get(CHAT_ERROR);
        if (failure.getStatus().getCode() == Status.Code.UNAUTHENTICATED && "SERVICE_TOKEN_INVALID".equals(code)) {
            return error(HttpStatus.UNAUTHORIZED, code);
        }
        if (failure.getStatus().getCode() == Status.Code.PERMISSION_DENIED && "SERVICE_SCOPE_REQUIRED".equals(code)) {
            return error(HttpStatus.FORBIDDEN, code);
        }
        return switch (failure.getStatus().getCode()) {
            case FAILED_PRECONDITION -> error(HttpStatus.CONFLICT, "INVALID_CHAT_STATE");
            case ALREADY_EXISTS -> error(HttpStatus.CONFLICT, "CHAT_CONFLICT");
            default -> {
                var result = ApiError.fromGrpc(failure, "CHAT_NOT_FOUND", "CHAT_CONFLICT");
                var headers = HttpHeaders.copyOf(result.getHeaders());
                headers.setCacheControl(CacheControl.noStore());
                yield new ResponseEntity<>(result.getBody(), headers, result.getStatusCode());
            }
        };
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalidRequest() {
        return error(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }

    private static StatusRuntimeException invalid() {
        return Status.INVALID_ARGUMENT.asRuntimeException();
    }

    private static SendMessageRequest message(long roomId, String content) {
        if (content == null) throw invalid();
        return SendMessageRequest.newBuilder().setRoomId(roomId).setContent(content).build();
    }

    private static MemberRequest member(long roomId, long userId) {
        return MemberRequest.newBuilder().setRoomId(roomId).setUserId(userId).build();
    }

    private static RoomPageRequest pageRequest(Long beforeId, Integer limit) {
        var input = RoomPageRequest.newBuilder();
        if (beforeId != null) input.setBeforeId(beforeId);
        if (limit != null) input.setLimit(limit);
        return input.build();
    }

    private static <T> ResponseEntity<T> response(HttpStatus status, T body) {
        return ResponseEntity.status(status).cacheControl(CacheControl.noStore()).body(body);
    }

    private static ResponseEntity<ApiError> error(HttpStatus status, String code) {
        return response(status, new ApiError(code, RequestIdFilter.currentId()));
    }
}
