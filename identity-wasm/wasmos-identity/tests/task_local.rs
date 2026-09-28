//! task_local scoping tests for the identity() accessor.

use iam_types::{
    AuthenticatedPrincipal, AuthenticationContext, Principal, PrincipalKind,
};
use wasmos_identity::{identity, with_identity};

fn test_principal(id: &str) -> AuthenticatedPrincipal {
    AuthenticatedPrincipal {
        principal: Principal {
            id: id.into(),
            kind: PrincipalKind::Service,
            display_name: None,
            attributes: vec![],
        },
        authn: AuthenticationContext {
            provider: "test".into(),
            methods: vec!["pwd".into()],
            assurance_level: None,
            authenticated_at: 1700000000,
        },
        claims: vec![],
        authorities: vec![],
        evidence: vec![],
    }
}

#[tokio::test]
async fn identity_returns_none_outside_any_scope() {
    assert!(identity().is_none());
}

#[tokio::test]
async fn identity_returns_scoped_principal() {
    let expected = test_principal("cobalt-svc");
    let observed = with_identity(Some(expected.clone()), async {
        identity()
    })
    .await;
    assert_eq!(observed, Some(expected));
}

#[tokio::test]
async fn identity_scope_ends_at_future_boundary() {
    let scoped = test_principal("terminology-svc");
    with_identity(Some(scoped), async {
        assert!(identity().is_some());
    })
    .await;
    // After the scope's future resolves, the ambient identity clears.
    assert!(identity().is_none());
}

#[tokio::test]
async fn identity_nested_scope_shadows_outer() {
    let outer = test_principal("outer");
    let inner = test_principal("inner");

    with_identity(Some(outer.clone()), async {
        assert_eq!(identity().as_ref().map(|p| p.principal.id.clone()), Some("outer".into()));

        with_identity(Some(inner.clone()), async {
            assert_eq!(identity().as_ref().map(|p| p.principal.id.clone()), Some("inner".into()));
        })
        .await;

        // Inner scope popped; outer restored.
        assert_eq!(identity().as_ref().map(|p| p.principal.id.clone()), Some("outer".into()));
    })
    .await;
}

#[tokio::test]
async fn identity_none_scope_clears_visible_principal() {
    let outer = test_principal("outer");

    with_identity(Some(outer.clone()), async {
        assert!(identity().is_some());

        with_identity(None, async {
            // Nested None scope hides the outer principal.
            assert!(identity().is_none());
        })
        .await;

        // Outer principal restored.
        assert!(identity().is_some());
    })
    .await;
}
