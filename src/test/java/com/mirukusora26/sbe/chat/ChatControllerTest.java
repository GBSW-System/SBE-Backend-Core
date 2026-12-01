package com.mirukusora26.sbe.chat;

import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.chat.v1.AiFolder;
import com.mirukusora26.sbe.grpc.chat.v1.AiFolderPage;
import com.mirukusora26.sbe.grpc.chat.v1.AiTurn;
import com.mirukusora26.sbe.grpc.chat.v1.AiTurnResult;
import com.mirukusora26.sbe.grpc.chat.v1.ChatGrpc;
import com.mirukusora26.sbe.grpc.chat.v1.Message;
import com.mirukusora26.sbe.grpc.chat.v1.MessageAuthor;
import com.mirukusora26.sbe.grpc.chat.v1.MessagePage;
import com.mirukusora26.sbe.grpc.chat.v1.Room;
import com.mirukusora26.sbe.grpc.chat.v1.RoomKind;
import com.mirukusora26.sbe.grpc.chat.v1.RoomPage;
import com.mirukusora26.sbe.grpc.chat.v1.ServiceAiSession;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import io.grpc.ManagedChannel;
import io.grpc.Metadata;
import io.grpc.Status;
import java.util.List;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.MediaType;
import org.springframework.test.context.TestPropertySource;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.argThat;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.ArgumentMatchers.isNull;
import static org.mockito.Mockito.doReturn;
import static org.mockito.Mockito.doThrow;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.get;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.post;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.header;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.jsonPath;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.status;

@WebMvcTest(ChatController.class)
@Import(WebSecurityConfig.class)
@TestPropertySource(properties = "SBE_AI_CHAT_ENABLED=true")
class ChatControllerTest {
    private static final String TOKEN = "Bearer test-session";
    private static final String SERVICE_HEADER = "X-SBE-Service-Token";
    private static final String SERVICE_TOKEN = "sbe_svc_test-sub-backend";
    private static final String DELEGATION = "Bearer sbe_dlg_" + "s".repeat(43);
    private static final String SERVICE_SESSION = "/service-account/ai/sessions/42";
    private static final String SCOPE = "notes.self";
    private static final String AI_TURNS = "/chat/rooms/11/ai-turns";
    private static final String MESSAGES = "/chat/rooms/11/messages";

    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    @MockitoBean AiChatProvider ai;
    private final ChatGrpc.ChatBlockingStub rpc = mock(ChatGrpc.ChatBlockingStub.class);

    @BeforeEach
    void configureGateway() {
        doReturn(rpc).when(gateway).forSession(any(ChatGrpc.ChatBlockingStub.class), eq(TOKEN));
        doReturn(rpc).when(gateway).forServiceUser(any(ChatGrpc.ChatBlockingStub.class), eq(TOKEN), eq(SERVICE_TOKEN));
        doReturn(rpc).when(gateway).forDelegatedService(any(ChatGrpc.ChatBlockingStub.class), eq(DELEGATION), eq(SERVICE_TOKEN), eq(SCOPE));
        doThrow(Status.UNAUTHENTICATED.asRuntimeException())
                .when(gateway).forSession(any(ChatGrpc.ChatBlockingStub.class), isNull());
        when(ai.isConfigured()).thenReturn(true);
    }

    @Test
    void requiresSessionForReadingChat() throws Exception {
        mvc.perform(get(MESSAGES))
                .andExpect(status().isUnauthorized())
                .andExpect(header().string("WWW-Authenticate", "Bearer"))
                .andExpect(jsonPath("$.code").value("AUTHENTICATION_REQUIRED"));
        verifyNoInteractions(rpc);
    }

    @Test
    void regularMessageRequiresOnlyUserSession() throws Exception {
        when(rpc.sendMessage(any())).thenReturn(userMessage(3, "Message"));
        mvc.perform(post(MESSAGES).header("Authorization", TOKEN).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"content\":\"Message\"}"))
                .andExpect(status().isCreated())
                .andExpect(jsonPath("$.senderUserId").value(5));
        verify(gateway, never()).forServiceUser(any(ChatGrpc.ChatBlockingStub.class), any(), any());
    }

    @Test
    void createsAndListsFoldersAndTheirSessionsUsingUserAuthentication() throws Exception {
        String folders = "/chat/ai-folders";
        String sessions = folders + "/7/sessions";
        var folder = AiFolder.newBuilder().setId(7).setTitle("Study").build();
        var room = Room.newBuilder().setId(11).setKind(RoomKind.ROOM_KIND_AI).setTitle("SQL")
                .setOwnerId(5).setAiFolderId(7).build();
        when(rpc.createAiFolder(any())).thenReturn(folder);
        when(rpc.createAi(any())).thenReturn(room);
        when(rpc.listAiFolders(any())).thenReturn(AiFolderPage.newBuilder().addFolders(folder).build());
        when(rpc.listAiFolderSessions(any())).thenReturn(RoomPage.newBuilder().addRooms(room).build());

        mvc.perform(post(folders).header("Authorization", TOKEN).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"title\":\"Study\"}"))
                .andExpect(status().isCreated()).andExpect(jsonPath("$.id").value(7));
        mvc.perform(post(sessions).header("Authorization", TOKEN).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"title\":\"SQL\"}"))
                .andExpect(status().isCreated()).andExpect(jsonPath("$.id").value(11))
                .andExpect(jsonPath("$.aiFolderId").value(7));
        mvc.perform(get(folders + "?beforeId=8").header("Authorization", TOKEN))
                .andExpect(status().isOk()).andExpect(jsonPath("$.folders[0].id").value(7));
        mvc.perform(get(sessions + "?limit=1").header("Authorization", TOKEN))
                .andExpect(status().isOk()).andExpect(jsonPath("$.rooms[0].id").value(11));
        verify(rpc).createAi(argThat(input -> input.hasFolderId() && input.getFolderId() == 7));
        verify(rpc).listAiFolders(argThat(input -> input.getBeforeId() == 8));
        verify(rpc).listAiFolderSessions(argThat(input -> input.getFolderId() == 7 && input.getLimit() == 1));
        verify(gateway, never()).forServiceUser(any(ChatGrpc.ChatBlockingStub.class), any(), any());
    }

    @Test
    void aiTurnsRequireOneServiceTokenHeader() throws Exception {
        String body = "{\"content\":\"Question\",\"allowExternalProcessing\":true}";
        mvc.perform(post(AI_TURNS).header("Authorization", TOKEN)
                        .contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isUnauthorized())
                .andExpect(jsonPath("$.code").value("SERVICE_TOKEN_REQUIRED"));
        mvc.perform(post(AI_TURNS).header("Authorization", TOKEN)
                        .header(SERVICE_HEADER, SERVICE_TOKEN, SERVICE_TOKEN)
                        .contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isUnauthorized())
                .andExpect(jsonPath("$.code").value("SERVICE_TOKEN_INVALID"));
        mvc.perform(post(AI_TURNS).header("Authorization", TOKEN)
                        .header(SERVICE_HEADER, "Bearer " + SERVICE_TOKEN)
                        .contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isUnauthorized())
                .andExpect(jsonPath("$.code").value("SERVICE_TOKEN_INVALID"));
        verifyNoInteractions(rpc);
    }

    @Test
    void translatesCoreServiceErrorsWithoutSendingToAi() throws Exception {
        var key = Metadata.Key.of("x-sbe-chat-error", Metadata.ASCII_STRING_MARSHALLER);
        var invalid = new Metadata();
        invalid.put(key, "SERVICE_TOKEN_INVALID");
        var scope = new Metadata();
        scope.put(key, "SERVICE_SCOPE_REQUIRED");
        when(rpc.beginAiTurn(any())).thenThrow(Status.UNAUTHENTICATED.asRuntimeException(invalid))
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException(scope));

        sendConfirmed().andExpect(status().isUnauthorized()).andExpect(jsonPath("$.code").value("SERVICE_TOKEN_INVALID"));
        sendConfirmed().andExpect(status().isForbidden()).andExpect(jsonPath("$.code").value("SERVICE_SCOPE_REQUIRED"));
        verify(ai, never()).reply(any());
    }

    @Test
    void doesNotSendAiInputWithoutExternalProcessingConfirmation() throws Exception {
        mvc.perform(post(AI_TURNS).header("Authorization", TOKEN).header(SERVICE_HEADER, SERVICE_TOKEN)
                        .contentType(MediaType.APPLICATION_JSON)
                        .content("{\"content\":\"Question\"}"))
                .andExpect(status().isBadRequest())
                .andExpect(jsonPath("$.code").value("AI_EXTERNAL_PROCESSING_CONFIRMATION_REQUIRED"));
        verifyNoInteractions(rpc);
        verify(ai, never()).reply(any());
    }

    @Test
    void permissionFailureDoesNotSendInputToProvider() throws Exception {
        when(rpc.beginAiTurn(any())).thenThrow(Status.PERMISSION_DENIED.asRuntimeException());
        sendConfirmed().andExpect(status().isForbidden());
        verify(ai, never()).reply(any());
    }

    @Test
    void sendsOnlyCanonicalInputAndHistoryThenReturnsStoredMessages() throws Exception {
        var old = userMessage(1, "Previous question");
        var oldReply = assistantMessage(2, "Previous answer");
        when(rpc.beginAiTurn(any())).thenReturn(AiTurn.newBuilder().setToken("internal-turn-token")
                .setPrompt("Question").addHistory(old).addHistory(oldReply).build());
        when(ai.reply(List.of(new AiChatProvider.Turn("user", "Previous question"),
                new AiChatProvider.Turn("assistant", "Previous answer"), new AiChatProvider.Turn("user", "Question"))))
                .thenReturn("Answer");
        when(rpc.finishAiTurn(any())).thenReturn(AiTurnResult.newBuilder().setUserMessage(userMessage(3, "Question"))
                .setAssistantMessage(assistantMessage(4, "Answer")).build());

        sendConfirmed().andExpect(status().isCreated())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.userMessage.senderUserId").value(5))
                .andExpect(jsonPath("$.assistantMessage.author").value("ASSISTANT"))
                .andExpect(jsonPath("$.assistantMessage.content").value("Answer"))
                .andExpect(jsonPath("$.token").doesNotExist());
        verify(rpc).finishAiTurn(argThat(input -> input.getRoomId() == 11
                && input.getToken().equals("internal-turn-token") && input.getReply().equals("Answer")));
        verify(rpc, never()).cancelAiTurn(any());
    }

    @Test
    void cancelsReservationWhenFinishCannotSave() throws Exception {
        when(rpc.beginAiTurn(any())).thenReturn(AiTurn.newBuilder().setToken("internal-turn-token")
                .setPrompt("Question").build());
        when(ai.reply(any())).thenReturn("Answer");
        when(rpc.finishAiTurn(any())).thenThrow(Status.UNAVAILABLE.asRuntimeException());

        sendConfirmed().andExpect(status().isServiceUnavailable());
        verify(rpc).cancelAiTurn(argThat(input -> input.getRoomId() == 11
                && input.getToken().equals("internal-turn-token")));
    }

    @Test
    void collectionViewUsesTheConfiguredExternalIdField() throws Exception {
        var room = Room.newBuilder().setId(11).setKind(RoomKind.ROOM_KIND_AI)
                .setAiFolderId(0).setExternalId(42).setExternalIdAlias("documentId").build();
        when(rpc.listAiFolderSessions(any())).thenReturn(RoomPage.newBuilder().addRooms(room).build());

        mvc.perform(get("/chat/ai-folders/0/sessions").header("Authorization", TOKEN))
                .andExpect(status().isOk()).andExpect(jsonPath("$.rooms[0].documentId").value(42))
                .andExpect(jsonPath("$.rooms[0].aiFolderId").value(0));
    }

    @Test
    void serviceRoutesRequireDelegationAndExposeBothSessionAndRoomIds() throws Exception {
        when(rpc.openServiceAiSession(any())).thenReturn(ServiceAiSession.newBuilder().setExternalId(42)
                .setRoomId(11).setAiFolderId(0).setTitle("Entry 42").build());
        when(rpc.listServiceAiMessages(any())).thenReturn(MessagePage.newBuilder().addMessages(userMessage(3, "Question")).build());

        mvc.perform(get(SERVICE_SESSION + "/messages").header("Authorization", "Bearer " + SERVICE_TOKEN))
                .andExpect(status().isUnauthorized());
        mvc.perform(post(SERVICE_SESSION).header("Authorization", "Bearer " + SERVICE_TOKEN)
                        .header("X-SBE-Delegation-Token", DELEGATION)
                        .header("X-SBE-Delegation-Scope", SCOPE)
                        .contentType(MediaType.APPLICATION_JSON)
                        .content("{\"collectionTitle\":\"Notes\",\"title\":\"Entry 42\"}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.id").value(42))
                .andExpect(jsonPath("$.aiFolderId").value(0)).andExpect(jsonPath("$.roomId").value(11));
        mvc.perform(get(SERVICE_SESSION + "/messages").header("Authorization", "Bearer " + SERVICE_TOKEN)
                        .header("X-SBE-Delegation-Token", DELEGATION).header("X-SBE-Delegation-Scope", SCOPE))
                .andExpect(status().isOk()).andExpect(jsonPath("$.messages[0].roomId").value(11));
        verify(rpc).openServiceAiSession(argThat(input -> input.getExternalId() == 42));
        verify(rpc).listServiceAiMessages(argThat(input -> input.getRoomId() == 42));
    }

    @Test
    void serviceChatSendsContextOnlyToTheProviderAfterConsentAndCoreAuthorization() throws Exception {
        var question = List.of(new AiChatProvider.Turn("user", "Question"));
        String context = "Reference material";
        String instructions = "Explain one improvement.";
        when(rpc.beginServiceAiTurn(any())).thenReturn(AiTurn.newBuilder().setToken("turn").setPrompt("Question").build());
        when(ai.reply(question, context, instructions)).thenReturn("Answer");
        when(rpc.finishServiceAiTurn(any())).thenReturn(AiTurnResult.newBuilder()
                .setUserMessage(userMessage(3, "Question")).setAssistantMessage(assistantMessage(4, "Answer")).build());
        String body = "{\"content\":\"Question\",\"context\":\"Reference material\",\"instructions\":\"Explain one improvement.\","
                + "\"allowExternalProcessing\":";

        servicePost(SERVICE_SESSION + "/ai-turns", body + "\"true\"}").andExpect(status().isBadRequest())
                .andExpect(jsonPath("$.code").value("AI_EXTERNAL_PROCESSING_CONFIRMATION_REQUIRED"));
        verifyNoInteractions(rpc);
        verify(ai, never()).reply(any(), any(), any());

        servicePost(SERVICE_SESSION + "/ai-turns", body + "true}").andExpect(status().isCreated())
                .andExpect(jsonPath("$.userMessage.roomId").value(11))
                .andExpect(jsonPath("$.userMessage.content").value("Question"));
        var ordered = org.mockito.Mockito.inOrder(rpc, ai);
        ordered.verify(rpc).beginServiceAiTurn(argThat(input -> input.getRoomId() == 42 && input.getContent().equals("Question")));
        ordered.verify(ai).reply(question, context, instructions);
        ordered.verify(rpc).finishServiceAiTurn(argThat(input -> input.getRoomId() == 42 && input.getReply().equals("Answer")));
    }

    @Test
    void completionChecksConsentAndAuthorizationWithoutCreatingAChatTurn() throws Exception {
        String body = "{\"prompt\":\"Summarize this\",\"instructions\":\"One line\",\"allowExternalProcessing\":";
        servicePost("/service-account/ai/completions", body + "1}").andExpect(status().isBadRequest());
        verifyNoInteractions(rpc);
        doThrow(Status.PERMISSION_DENIED.asRuntimeException()).doReturn(Empty.getDefaultInstance())
                .when(rpc).authorizeAiCompletion(Empty.getDefaultInstance());
        servicePost("/service-account/ai/completions", body + "true}").andExpect(status().isForbidden());
        verify(ai, never()).complete(any(), any());
        when(ai.complete("Summarize this", "One line")).thenReturn("A summary.");

        servicePost("/service-account/ai/completions", body + "true}").andExpect(status().isOk())
                .andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.content").value("A summary."));
        verify(rpc, never()).beginServiceAiTurn(any());
    }

    private org.springframework.test.web.servlet.ResultActions servicePost(String path, String content) throws Exception {
        return mvc.perform(post(path).header("Authorization", "Bearer " + SERVICE_TOKEN)
                .header("X-SBE-Delegation-Token", DELEGATION).header("X-SBE-Delegation-Scope", SCOPE)
                .contentType(MediaType.APPLICATION_JSON).content(content));
    }

    private org.springframework.test.web.servlet.ResultActions sendConfirmed() throws Exception {
        return mvc.perform(post(AI_TURNS).header("Authorization", TOKEN).header(SERVICE_HEADER, SERVICE_TOKEN)
                .contentType(MediaType.APPLICATION_JSON)
                .content("{\"content\":\"  Question  \",\"allowExternalProcessing\":true}"));
    }

    private static Message userMessage(long id, String content) {
        return Message.newBuilder().setId(id).setRoomId(11).setAuthor(MessageAuthor.MESSAGE_AUTHOR_USER)
                .setSenderUserId(5).setContent(content).build();
    }

    private static Message assistantMessage(long id, String content) {
        return Message.newBuilder().setId(id).setRoomId(11)
                .setAuthor(MessageAuthor.MESSAGE_AUTHOR_ASSISTANT).setContent(content).build();
    }
}
