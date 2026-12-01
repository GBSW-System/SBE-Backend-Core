package com.mirukusora26.sbe.access;

import static org.mockito.ArgumentMatchers.argThat;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.post;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

import com.mirukusora26.sbe.grpc.directory.v1.AccountDirectoryGrpc;
import com.mirukusora26.sbe.grpc.directory.v1.BootstrapAccountResult;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

/** 로컬 전용 최초 관리자 생성 API의 연결 주소 제한, 입력 검증, 오류 변환을 검증한다. */
@WebMvcTest(BootstrapAccountController.class)
@Import(WebSecurityConfig.class)
class BootstrapAccountControllerTest {
    private static final String BODY =
            "{\"loginId\":\"root\",\"password\":\"classroom-testing-passphrase\",\"name\":\"관리자\"}";

    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    private final AccountDirectoryGrpc.AccountDirectoryBlockingStub directory =
            mock(AccountDirectoryGrpc.AccountDirectoryBlockingStub.class);

    /** 게이트웨이 호출이 같은 디렉터리 대역에 연결되도록 설정한다. */
    @BeforeEach
    void connect() {
        doReturn(directory)
                .when(gateway)
                .forGateway(any(AccountDirectoryGrpc.AccountDirectoryBlockingStub.class));
    }

    /** 로컬 요청은 토큰 없이 201을 받고, 응답에는 비밀번호 없이 남은 횟수만 담기며 계정 유형은 기본값에 맡긴다. */
    @Test
    void createsAccountWithoutBearerTokenFromLoopback() throws Exception {
        when(directory.createBootstrapAccount(any()))
                .thenReturn(BootstrapAccountResult.newBuilder().setUserId(7).setRemainingUses(1).build());
        mvc.perform(post("/admin/create").contentType(MediaType.APPLICATION_JSON).content(BODY))
                .andExpect(status().isCreated())
                .andExpect(header().string("Cache-Control", org.hamcrest.Matchers.containsString("no-store")))
                .andExpect(jsonPath("$.userId").value(7))
                .andExpect(jsonPath("$.loginId").value("root"))
                .andExpect(jsonPath("$.remainingUses").value(1))
                .andExpect(content().string(org.hamcrest.Matchers.not(org.hamcrest.Matchers.containsString("classroom"))));
        verify(directory)
                .createBootstrapAccount(
                        argThat(
                                r ->
                                        r.getLoginId().equals("root")
                                                && r.getPassword().equals("classroom-testing-passphrase")
                                                && r.getName().equals("관리자")
                                                && r.getAccountType().isEmpty()));
    }

    /** 원격 주소에서 온 요청은 TLS를 쓰더라도 코어를 호출하지 않고 403 LOCAL_ONLY로 끝난다. */
    @Test
    void rejectsRemotePeersBeforeCallingCore() throws Exception {
        mvc.perform(
                        post("/admin/create")
                                .with(
                                        request -> {
                                            request.setRemoteAddr("192.0.2.9");
                                            request.setSecure(true);
                                            return request;
                                        })
                                .contentType(MediaType.APPLICATION_JSON)
                                .content(BODY))
                .andExpect(status().isForbidden())
                .andExpect(jsonPath("$.code").value("LOCAL_ONLY"));
        verifyNoInteractions(directory);
    }

    /** 헤더로 루프백을 가장해도 실제 연결 주소가 원격이면 거절한다. */
    @Test
    void ignoresForwardedHeaders() throws Exception {
        mvc.perform(
                        post("/admin/create")
                                .with(
                                        request -> {
                                            request.setRemoteAddr("192.0.2.9");
                                            request.setSecure(true);
                                            return request;
                                        })
                                .header("X-Forwarded-For", "127.0.0.1")
                                .contentType(MediaType.APPLICATION_JSON)
                                .content(BODY))
                .andExpect(status().isForbidden());
        verifyNoInteractions(directory);
    }

    /** 연결은 루프백이어도 Host가 외부 도메인이면(DNS 리바인딩) 코어를 호출하지 않고 거절한다. */
    @Test
    void rejectsNonLocalHostHeaderEvenFromLoopback() throws Exception {
        mvc.perform(
                        post("/admin/create")
                                .with(
                                        request -> {
                                            request.setServerName("evil.example");
                                            return request;
                                        })
                                .contentType(MediaType.APPLICATION_JSON)
                                .content(BODY))
                .andExpect(status().isForbidden())
                .andExpect(jsonPath("$.code").value("LOCAL_ONLY"));
        verifyNoInteractions(directory);
    }

    /** 한도 소진은 403 BOOTSTRAP_LIMIT_REACHED, 로그인 ID 중복은 409로 변환된다. */
    @Test
    void mapsLimitAndConflictFromCore() throws Exception {
        when(directory.createBootstrapAccount(any()))
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException())
                .thenThrow(Status.ALREADY_EXISTS.asRuntimeException());
        mvc.perform(post("/admin/create").contentType(MediaType.APPLICATION_JSON).content(BODY))
                .andExpect(status().isForbidden())
                .andExpect(jsonPath("$.code").value("BOOTSTRAP_LIMIT_REACHED"));
        mvc.perform(post("/admin/create").contentType(MediaType.APPLICATION_JSON).content(BODY))
                .andExpect(status().isConflict())
                .andExpect(jsonPath("$.code").value("ACCOUNT_CONFLICT"));
    }

    /** 필수 필드가 없거나 JSON이 아니면 코어를 호출하지 않고 400을 반환한다. */
    @Test
    void rejectsMalformedBodies() throws Exception {
        for (String body : new String[] {"{\"loginId\":\"root\",\"name\":\"관리자\"}", "[]", "{broken"}) {
            mvc.perform(post("/admin/create").contentType(MediaType.APPLICATION_JSON).content(body))
                    .andExpect(status().isBadRequest());
        }
        verifyNoInteractions(directory);
    }
}
