use super::*;
use std::{collections::VecDeque, sync::Mutex};
use async_trait::async_trait;
use crate::mcp::{ConnectionInfo, ToolResultPayload};

struct Fake(Mutex<VecDeque<(&'static str, Value)>>);
#[async_trait]
impl TodoSource for Fake {
    async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
    async fn close(&mut self) {}
    async fn call_tool(&self, tool: &str, args: &serde_json::Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
        let (expected, value) = self.0.lock().unwrap().pop_front().expect("unexpected request");
        assert_eq!(tool, expected, "目录只能发出预期的读取请求");
        if tool == "search_by_mql" {
            assert_eq!(args["project_key"], "p");
            if args.get("mql").is_some() { assert_eq!(args["mql"], "SELECT `work_item_id`, `name` FROM `p`.`projects`"); }
            else { assert_eq!(args["group_pagination_list"][0]["page_num"], 2); }
        }
        Ok(ToolResultPayload::from_json(value))
    }
}
fn fields() -> Value { json!({"list":[{"field_name":"所属项目","field_key":"custom-project",
    "field_type":"workitem_related_select","related_work_item_info":[{"project_key":"p","work_item_type":"projects"}]}],
    "pagination":{"has_more":false}}) }
fn page(ids: &[u32]) -> Value { json!({"session_id":"s","list":[{"count":3,"group_infos":[{"group_id":"g"}]}],
    "data":{"g":ids.iter().map(|id|json!({"moql_field_list":[{"key":"work_item_id","value":{"long_value":id}},
    {"key":"name","value":{"string_value":format!("项目{id}")}}]})).collect::<Vec<_>>()}}) }

#[test]
fn project_relationship_is_independent_of_space_name_and_supports_multiple_values() {
    let data=json!({"work_item_attribute":{"owned_project":{"name":"不能当作项目"}},"work_item_fields":[
        {"name":"所属项目","key":"custom-project","value":[{"id":1,"name":"项目甲"},{"id":"2","name":"项目乙"}]},
        {"name":"其他关联","key":"other","value":{"id":3,"name":"其他"}}]});
    let refs=related_projects(&data);
    assert_eq!(refs.len(),2);
    assert_eq!(refs[0].id,"1");
    assert_eq!(refs[1].name,"项目乙");
    assert!(related_projects(&json!({"work_item_attribute":{"owned_project":{"name":"空间"}}})).is_empty());
}

#[test]
fn collection_relationship_is_a_project_but_other_relationships_are_not() {
    let data=json!({"work_item_fields":[
        {"name":"所属合集","key":"collection","value":{"id":9,"name":"项目甲"}},
        {"name":"所属需求","key":"story","value":{"id":10,"name":"需求甲"}},
        {"name":"所属模块","key":"module","value":[{"label":"模块甲","value":"m"}]},
        {"name":"所属项目","key":"empty","value":null}]});
    assert_eq!(related_projects(&data),vec![RelatedProject {
        field_key:"collection".into(),id:"9".into(),name:"项目甲".into() }]);
}

#[tokio::test]
async fn collection_directory_includes_projects_without_current_items() {
    let mut config=fields();
    config["list"][0]["field_name"]=json!("所属合集");
    config["list"][0]["field_key"]=json!("collection");
    let fake=Fake(Mutex::new(VecDeque::from([("list_workitem_field_config",config),
        ("search_by_mql",page(&[1,2,3]))])));
    let options=project_options(&fake,"p","story",3).await.unwrap();
    assert_eq!(options.len(),3);
    assert!(options.iter().all(|p|p.project.field_key=="collection"));
}

#[tokio::test]
async fn space_name_requires_matching_identity_and_reads_later_pages() {
    let fake=Fake(Mutex::new(VecDeque::from([
        ("search_project_info",json!({"projects":[{"project_key":"other","name":"同名其他空间"}],"pagination":{"has_more":true}})),
        ("search_project_info",json!({"projects":[{"project_key":"p","name":"正式空间名","simple_name":"alias"}],"pagination":{"has_more":false}})),
    ])));
    assert_eq!(resolve_space(&fake,"p",&BTreeSet::from(["项目名".into()]),3).await.unwrap().1,"正式空间名");
}

#[tokio::test]
async fn discovers_spaces_without_todos_and_preserves_cached_project_options() {
    struct Spaces(Mutex<u32>);
    #[async_trait]
    impl TodoSource for Spaces {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
        async fn close(&mut self) {}
        async fn call_tool(&self, tool: &str, args: &serde_json::Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
            assert_eq!(tool, "search_project_info");
            assert_eq!(args.len(), 1);
            let mut page = self.0.lock().unwrap();
            *page += 1;
            assert_eq!(args["page_num"], *page);
            Ok(ToolResultPayload::from_json(if *page == 1 {
                json!({"projects":[{"project_key":"p","simple_name":"alias","name":"空间甲"}],"pagination":{"has_more":true}})
            } else {
                json!({"projects":[{"project_key":"q","name":"空间乙"}],"pagination":{"has_more":false}})
            }))
        }
    }
    let cached = vec![SpaceCatalog { project_key:"alias".into(), name:None, simple_name:None,
        projects:vec![ProjectOption { type_key:"story".into(), project:RelatedProject {
            field_key:"field".into(), id:"1".into(), name:"项目".into() } }] }];
    let discovery = discover_spaces(&Spaces(Mutex::new(0)), cached, 2).await.unwrap();
    assert!(discovery.has_remote_spaces);
    assert_eq!(discovery.spaces.iter().map(|s|s.project_key.as_str()).collect::<Vec<_>>(), ["p", "q"]);
    assert_eq!(discovery.spaces[0].name.as_deref(), Some("空间甲"));
    assert_eq!(discovery.spaces[0].projects.len(), 1);
}

#[tokio::test]
async fn space_discovery_reports_empty_remote_results_without_dropping_cached_spaces() {
    let cached = vec![SpaceCatalog { project_key:"cached".into(), name:Some("旧目录".into()),
        simple_name:None, projects:Vec::new() }];
    let empty_with_cache = Fake(Mutex::new(VecDeque::from([("search_project_info", json!({"projects":[],"pagination":{"has_more":false}}))])));
    let discovery = discover_spaces(&empty_with_cache, cached, 2).await.unwrap();
    assert!(!discovery.has_remote_spaces);
    assert_eq!(discovery.spaces.len(), 1);
    assert_eq!(discovery.spaces[0].project_key, "cached");

    let empty = Fake(Mutex::new(VecDeque::from([("search_project_info", json!({"projects":[],"pagination":{"has_more":false}}))])));
    let discovery = discover_spaces(&empty, Vec::new(), 2).await.unwrap();
    assert!(!discovery.has_remote_spaces);
    assert!(discovery.spaces.is_empty());
    let incomplete = Fake(Mutex::new(VecDeque::from([("search_project_info", json!({"projects":[],"pagination":{"has_more":true}}))])));
    assert!(discover_spaces(&incomplete, Vec::new(), 2).await.is_err());
    let limited = Fake(Mutex::new(VecDeque::from([("search_project_info", json!({"projects":[{"project_key":"p","name":"空间"}],"pagination":{"has_more":true}}))])));
    assert!(discover_spaces(&limited, Vec::new(), 1).await.is_err());
}

#[tokio::test]
async fn project_directory_reads_all_records_even_without_matching_todos() {
    let fake=Fake(Mutex::new(VecDeque::from([("list_workitem_field_config",fields()),
        ("search_by_mql",page(&[1,2])),("search_by_mql",page(&[3]))])));
    let options=project_options(&fake,"p","story",3).await.unwrap();
    assert_eq!(options.iter().map(|p|p.project.id.as_str()).collect::<Vec<_>>(),["1","2","3"]);
    assert!(options.iter().all(|p|p.type_key=="story" && p.project.field_key=="custom-project"));
}

#[tokio::test]
async fn incomplete_or_duplicate_project_pages_are_not_successful_directories() {
    for next in [page(&[]),page(&[2])] {
        let fake=Fake(Mutex::new(VecDeque::from([("list_workitem_field_config",fields()),
            ("search_by_mql",page(&[1,2])),("search_by_mql",next)])));
        assert!(project_options(&fake,"p","story",3).await.is_err());
    }
}

#[tokio::test]
async fn alias_and_canonical_inputs_merge_new_options_for_all_types() {
    let identity = json!({"projects":[{"project_key":"p","simple_name":"alias","name":"正式空间"}],"pagination":{"has_more":false}});
    let fake=Fake(Mutex::new(VecDeque::from([
        ("search_project_info",identity.clone()), ("list_workitem_field_config",fields()), ("search_by_mql",page(&[1,2,3])),
        ("search_project_info",identity), ("list_workitem_field_config",fields()), ("search_by_mql",page(&[1,2,3])),
    ])));
    let inputs = std::collections::BTreeMap::from([
        ("alias".into(),CatalogInput { types:BTreeSet::from(["story".into()]), ..Default::default() }),
        ("p".into(),CatalogInput { types:BTreeSet::from(["issue".into()]), ..Default::default() }),
    ]);
    let result=refresh_catalog(&fake,inputs,Vec::new(),3,None).await.unwrap();
    assert!(result.warnings.is_empty());
    assert!(result.warning_kinds.is_empty());
    assert_eq!(result.spaces.len(),1);
    let projects=&result.spaces[0].projects;
    assert_eq!(projects.len(),6);
    assert_eq!(projects.iter().filter(|p|p.type_key=="story").count(),3);
    assert_eq!(projects.iter().filter(|p|p.type_key=="issue").count(),3);
}

#[test]
fn catalog_rejects_late_results_after_a_new_refresh_or_credential_change() {
    let path=std::env::temp_dir().join(format!("fstodo-catalog-{}-{}.db",std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    {
        let first=crate::store::Store::open(&path).unwrap();
        let second=crate::store::Store::open(&path).unwrap();
        let old=first.begin_workspace_catalog_refresh().unwrap();
        let latest=second.begin_workspace_catalog_refresh().unwrap();
        let space=SpaceCatalog { project_key:"p".into(), name:Some("新目录".into()), simple_name:None, projects:Vec::new() };
        assert!(second.save_workspace_catalog(latest,&[space]).unwrap());
        assert!(!first.save_workspace_catalog(old,&[]).unwrap());
        assert_eq!(first.workspace_catalog().unwrap()[0].name.as_deref(),Some("新目录"));
        let before_token=first.begin_workspace_catalog_refresh().unwrap();
        second.save_token_ciphertext(b"test-ciphertext").unwrap();
        assert!(!first.save_workspace_catalog(before_token,&[]).unwrap());
        assert_eq!(second.workspace_catalog().unwrap().len(),1);
    }
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn alias_only_cached_options_survive_failed_refresh_during_canonical_merge() {
    for input_key in ["alias","p"] {
    for space_read_ok in [true,false] {
    let fake=Fake(Mutex::new(VecDeque::from([
        ("search_project_info",if space_read_ok {
            json!({"projects":[{"project_key":"p","simple_name":"alias","name":"正式空间"}],"pagination":{"has_more":false}})
        } else { json!({"unrecognized":"response"}) }),
        ("list_workitem_field_config",json!({"unrecognized":"response"})),
    ])));
    let option=|kind: &str| ProjectOption { type_key:kind.into(), project:RelatedProject {
        field_key:"custom".into(), id:kind.into(), name:kind.into() } };
    let cached=vec![
        SpaceCatalog { project_key:"p".into(), name:Some("正式空间".into()), simple_name:Some("alias".into()), projects:vec![option("issue")] },
        SpaceCatalog { project_key:"alias".into(), name:None, simple_name:None, projects:vec![option("story")] },
    ];
    let inputs=std::collections::BTreeMap::from([(input_key.into(),CatalogInput {
        types:BTreeSet::from(["story".into()]), ..Default::default() })]);
    let result=refresh_catalog(&fake,inputs,cached,3,None).await.unwrap();
    assert_eq!(result.warnings.len(),if space_read_ok { 1 } else { 2 });
    assert_eq!(result.warning_kinds,vec!["parse"; result.warnings.len()]);
    assert_eq!(result.spaces.len(),1);
    assert_eq!(result.spaces[0].project_key,"p");
    assert_eq!(result.spaces[0].projects.len(),2);
    }
    }
}

#[tokio::test]
async fn catalog_failures_expose_stable_kinds_and_redacted_diagnostics_without_losing_cache() {
    struct FailingCatalog;
    #[async_trait]
    impl TodoSource for FailingCatalog {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
        async fn close(&mut self) {}
        async fn call_tool(&self, tool: &str, _: &serde_json::Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
            match tool {
                "search_project_info" => Err(BackendError::Auth {
                    endpoint: "https://service.example.invalid/mcp".into(), challenge: None,
                    detail: "fixture-token rejected".into(),
                }),
                "list_workitem_field_config" => Ok(ToolResultPayload::from_json(fields())),
                "search_by_mql" => Ok(ToolResultPayload {
                    is_error: true, structured: None,
                    text_blocks: vec!["RPCError: search timeout; token=fixture-token; log_id: example-log".into()],
                }),
                _ => panic!("目录不应发出其他请求：{tool}"),
            }
        }
    }
    let cached = vec![SpaceCatalog {
        project_key: "p".into(), name: Some("正式空间".into()), simple_name: None,
        projects: vec![ProjectOption { type_key: "story".into(), project: RelatedProject {
            field_key: "custom-project".into(), id: "1".into(), name: "历史项目".into(),
        } }],
    }];
    let expected = serde_json::to_value(&cached).unwrap();
    let inputs = std::collections::BTreeMap::from([("p".into(), CatalogInput {
        types: BTreeSet::from(["story".into()]), ..Default::default()
    })]);
    let result = refresh_catalog(&FailingCatalog, inputs, cached, 3, Some("fixture-token")).await.unwrap();
    assert_eq!(result.warning_kinds, ["auth", "tool"]);
    assert_eq!(result.warnings.len(), 2);
    assert!(result.warnings[1].contains("search_by_mql"));
    assert!(result.warnings[1].contains("example-log"));
    assert!(result.warnings.iter().all(|warning| !warning.contains("fixture-token") && warning.contains("***")));
    assert_eq!(serde_json::to_value(&result.spaces).unwrap(), expected);
}

#[tokio::test]
async fn verified_space_skips_non_retriable_missing_work_item_type_without_warning() {
    struct MixedTypes;
    #[async_trait]
    impl TodoSource for MixedTypes {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
        async fn close(&mut self) {}
        async fn call_tool(&self, tool: &str, args: &serde_json::Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
            match tool {
                "search_project_info" => Ok(ToolResultPayload::from_json(json!({
                    "projects":[{"project_key":"p","name":"正式空间","simple_name":"alias"}],
                    "pagination":{"has_more":false}
                }))),
                "list_workitem_field_config" => match args.get("work_item_type").and_then(Value::as_str) {
                    Some("disabled_story") => Ok(ToolResultPayload {
                        is_error: true, structured: None,
                        text_blocks: vec!["error=WorkItemTypeNotFound,message=work item type disabled_story not found,retriable=false\nlogid: fixture-log".into()],
                    }),
                    Some("issue") => Ok(ToolResultPayload::from_json(fields())),
                    other => panic!("意外的工作项类型：{other:?}"),
                },
                "search_by_mql" => Ok(ToolResultPayload::from_json(page(&[1, 2, 3]))),
                _ => panic!("目录不应发出其他请求：{tool}"),
            }
        }
    }
    let cached = vec![SpaceCatalog {
        project_key: "p".into(), name: Some("正式空间".into()), simple_name: Some("alias".into()),
        projects: vec![
            ProjectOption { type_key: "disabled_story".into(), project: RelatedProject {
                field_key: "custom-project".into(), id: "99".into(), name: "旧停用项目".into(),
            } },
            ProjectOption { type_key: "issue".into(), project: RelatedProject {
                field_key: "custom-project".into(), id: "0".into(), name: "旧缺陷项目".into(),
            } },
        ],
    }];
    let inputs = std::collections::BTreeMap::from([("p".into(), CatalogInput {
        types: BTreeSet::from(["disabled_story".into(), "issue".into()]), ..Default::default()
    })]);
    let result = refresh_catalog(&MixedTypes, inputs, cached, 3, None).await.unwrap();
    assert!(result.warnings.is_empty());
    assert!(result.warning_kinds.is_empty());
    assert_eq!(result.spaces.len(), 1);
    let projects = &result.spaces[0].projects;
    assert_eq!(projects.len(), 3);
    assert!(projects.iter().all(|p| p.type_key == "issue"));
}

#[tokio::test]
async fn unverified_space_retriable_or_other_tool_type_not_found_keeps_warning_and_cache() {
    struct GuardedCatalog { space_ok: bool, field_error: Option<&'static str>, mql_error: Option<&'static str> }
    #[async_trait]
    impl TodoSource for GuardedCatalog {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
        async fn close(&mut self) {}
        async fn call_tool(&self, tool: &str, _: &serde_json::Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
            match tool {
                "search_project_info" if self.space_ok => Ok(ToolResultPayload::from_json(json!({
                    "projects":[{"project_key":"p","name":"正式空间"}],
                    "pagination":{"has_more":false}
                }))),
                "search_project_info" => Err(BackendError::Connection {
                    endpoint: "https://service.example.invalid/mcp".into(), detail: "timeout".into(),
                }),
                "list_workitem_field_config" => match self.field_error {
                    Some(text) => Ok(ToolResultPayload { is_error: true, structured: None, text_blocks: vec![text.into()] }),
                    None => Ok(ToolResultPayload::from_json(fields())),
                },
                "search_by_mql" => Ok(ToolResultPayload {
                    is_error: true, structured: None, text_blocks: vec![self.mql_error.unwrap().into()],
                }),
                _ => panic!("目录不应发出其他请求：{tool}"),
            }
        }
    }
    let cached = || vec![SpaceCatalog {
        project_key: "p".into(), name: Some("正式空间".into()), simple_name: None,
        projects: vec![ProjectOption { type_key: "story".into(), project: RelatedProject {
            field_key: "custom-project".into(), id: "1".into(), name: "历史项目".into(),
        } }],
    }];
    let inputs = || std::collections::BTreeMap::from([("p".into(), CatalogInput {
        types: BTreeSet::from(["story".into()]), ..Default::default()
    })]);
    let cases = [
        (GuardedCatalog { space_ok: true, field_error: Some("error=WorkItemTypeNotFound,retriable=true"), mql_error: None }, vec!["tool"]),
        (GuardedCatalog { space_ok: true, field_error: Some("error=WorkItemTypeNotFound,message=missing"), mql_error: None }, vec!["tool"]),
        (GuardedCatalog { space_ok: true, field_error: Some("error=OtherError,retriable=false"), mql_error: None }, vec!["tool"]),
        (GuardedCatalog { space_ok: false, field_error: Some("error=WorkItemTypeNotFound,retriable=false"), mql_error: None }, vec!["connection", "tool"]),
        (GuardedCatalog { space_ok: true, field_error: None, mql_error: Some("error=WorkItemTypeNotFound,retriable=false") }, vec!["tool"]),
    ];
    for (client, expected_kinds) in cases {
        let result = refresh_catalog(&client, inputs(), cached(), 3, None).await.unwrap();
        assert_eq!(result.warning_kinds, expected_kinds);
        assert_eq!(result.warnings.len(), expected_kinds.len());
        assert_eq!(result.spaces[0].projects.len(), 1);
        assert_eq!(result.spaces[0].projects[0].project.id, "1");
    }
}
