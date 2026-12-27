from django.urls import include, path

urlpatterns = [path("bok/", include("grundbok_django.urls"))]
