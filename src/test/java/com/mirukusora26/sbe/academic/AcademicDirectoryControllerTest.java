package com.mirukusora26.sbe.academic;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.school.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

@WebMvcTest(AcademicDirectoryController.class)
@Import(WebSecurityConfig.class)
class AcademicDirectoryControllerTest {
    static final String SESSION = "Bearer academic-test";
    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    final AcademicDirectoryGrpc.AcademicDirectoryBlockingStub school = mock(AcademicDirectoryGrpc.AcademicDirectoryBlockingStub.class);

    @BeforeEach void setup() {
        doReturn(school).when(gateway).forSession(any(AcademicDirectoryGrpc.AcademicDirectoryBlockingStub.class), eq(SESSION));
    }
    @Test void readSelfPlacementWithoutAcceptingAnImpersonatedSubject() throws Exception {
        when(school.getPlacement(DirectoryPlacementRequest.newBuilder().setDate("2024-04-01").build()))
                .thenReturn(SchoolDocument.newBuilder().setJson("{\"classId\":5}").build());
        mvc.perform(get("/me/placement").header("Authorization", SESSION).param("date", "2024-04-01").param("studentId", "999"))
                .andExpect(status().isOk()).andExpect(header().string("Cache-Control", "no-store")).andExpect(jsonPath("$.classId").value(5));
    }
    @Test void currentSemesterUsesTheCurrentDayRpc() throws Exception {
        when(school.readCatalog(SchoolCatalogRead.newBuilder().setCatalog(SchoolCatalog.SEMESTERS).setCurrent(true).build()))
                .thenReturn(SchoolDocument.newBuilder().setJson("{\"id\":3}").build());
        mvc.perform(get("/academic/semesters/current").header("Authorization", SESSION))
                .andExpect(status().isOk()).andExpect(jsonPath("$.id").value(3));
    }
    @Test void scopedRosterDenialReturnsForbidden() throws Exception {
        when(school.getRoster(DirectoryRosterRequest.newBuilder().setClassId(2).setDate("2024-03-01").build()))
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException());
        mvc.perform(get("/academic/classes/2/roster").header("Authorization", SESSION).param("date", "2024-03-01"))
                .andExpect(status().isForbidden());
    }
    @Test void replayAfterStalePreviewReturnsConflict() throws Exception {
        when(school.applyBatch(SchoolBatchApply.newBuilder().setBatchId("test-batch").build())).thenThrow(Status.ABORTED.asRuntimeException());
        mvc.perform(post("/academic/batches/test-batch/apply").header("Authorization", SESSION))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("REVISION_CONFLICT"));
    }
}
