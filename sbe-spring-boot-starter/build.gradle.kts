plugins {
    `java-library`
    `maven-publish`
}

group = "com.mirukusora26.sbe"
version = "0.3.0"

java {
    toolchain.languageVersion = JavaLanguageVersion.of(25)
}

repositories {
    mavenCentral()
}

dependencies {
    implementation(platform("org.springframework.boot:spring-boot-dependencies:4.2.0"))
    implementation("org.springframework.boot:spring-boot-starter-restclient")
    implementation("org.springframework.boot:spring-boot-web-server")

    testImplementation("org.springframework.boot:spring-boot-tomcat")
    testImplementation("org.springframework:spring-test")
    testImplementation("org.junit.jupiter:junit-jupiter")
    testImplementation("org.assertj:assertj-core")
    testImplementation("org.hamcrest:hamcrest")
    testImplementation("org.mockito:mockito-core")
    testRuntimeOnly("org.skyscreamer:jsonassert")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
}

tasks.test {
    useJUnitPlatform()
}

publishing {
    publications {
        create<MavenPublication>("starter") {
            from(components["java"])
        }
    }
    repositories {
        maven {
            name = "localStarter"
            url = layout.buildDirectory.dir("repository").get().asFile.toURI()
        }
    }
}

// 이전 버전이나 Maven 저장소의 시각별 메타데이터가 릴리스에 섞이지 않게 한다.
tasks.register<Zip>("starterArchive") {
    dependsOn("publishAllPublicationsToLocalStarterRepository")
    archiveFileName.set("sbe-starter-${project.version}.zip")
    from(layout.buildDirectory.dir("repository")) {
        include("com/mirukusora26/sbe/sbe-spring-boot-starter/${project.version}/**")
    }
}
